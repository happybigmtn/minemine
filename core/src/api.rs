//! The platform contract, ported from platform/core/src/api.ts. JSON shapes keep the TypeScript
//! field names, so a view or a cue reads the same to a client of either engine.
use crate::json::Json;
use crate::rng::Rng;
use std::collections::BTreeMap;

pub type Seat = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Places,
    ByScore,
    LastPlacePays,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Places => "places",
            Scheme::ByScore => "byScore",
            Scheme::LastPlacePays => "lastPlacePays",
        }
    }

    pub fn parse(s: &str) -> Option<Scheme> {
        match s {
            "places" => Some(Scheme::Places),
            "byScore" => Some(Scheme::ByScore),
            "lastPlacePays" => Some(Scheme::LastPlacePays),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tally {
    Scores,
    Wins,
}

impl Tally {
    pub fn as_str(self) -> &'static str {
        match self {
            Tally::Scores => "scores",
            Tally::Wins => "wins",
        }
    }

    pub fn parse(s: &str) -> Option<Tally> {
        match s {
            "scores" => Some(Tally::Scores),
            "wins" => Some(Tally::Wins),
            _ => None,
        }
    }
}

/// What a heat is configured with. Fixed when the heat is created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatConfig {
    pub game: String,
    pub seats: usize,
    /// The buy-in per seat in the smallest unit, as a decimal string. "0" in practice play.
    pub buy_in: String,
    /// How the pool is split by final place, in basis points, first place first.
    pub payout_bps: Vec<u32>,
    pub scheme: Option<Scheme>,
    pub heats: Option<i64>,
    pub tally: Option<Tally>,
    pub room: Option<String>,
    /// Game-specific options, validated by the game.
    pub options: Json,
}

impl HeatConfig {
    /// The config as a log holds it.
    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("game".to_string(), Json::from(&self.game));
        o.insert("seats".to_string(), Json::from(self.seats));
        o.insert("buyIn".to_string(), Json::from(&self.buy_in));
        o.insert(
            "payoutBps".to_string(),
            Json::arr(self.payout_bps.iter().copied()),
        );
        o.insert("room".to_string(), Json::from(self.room.clone()));
        o.insert("options".to_string(), self.options.clone());
        if let Some(s) = self.scheme {
            o.insert("scheme".to_string(), Json::from(s.as_str()));
        }
        if let Some(h) = self.heats {
            o.insert("heats".to_string(), Json::Int(h));
        }
        if let Some(t) = self.tally {
            o.insert("tally".to_string(), Json::from(t.as_str()));
        }
        Json::Obj(o)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseKind {
    Act,
    Show,
}

/// One step of a round as the table shows it. `Act` phases take actions; `Show` phases only play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhaseSpec {
    pub id: String,
    pub kind: PhaseKind,
    pub line: String,
    pub ms: i64,
    /// Actions in this phase are hidden from other seats until it ends.
    pub sealed: bool,
    pub round: u32,
    pub rounds: u32,
    pub multiplier: i64,
    /// Where the round is in the heat, for a table on the kit: `opening`, `middle`, `finish` or
    /// `tie`. None, and absent from the JSON, for a table not on the kit.
    pub part: Option<&'static str>,
    /// An act phase that ends early once every live seat is ready ends this many ms after the
    /// action that made it so, and an action in that time starts the wait again, up to the
    /// phase's own `ms`. None, and absent from the JSON: the phase ends at that action.
    pub grace_ms: Option<i64>,
}

impl PhaseSpec {
    pub fn to_json(&self) -> Json {
        let mut o = self.base_json();
        if let (Json::Obj(map), Some(part)) = (&mut o, self.part) {
            map.insert("part".to_string(), Json::from(part));
        }
        if let (Json::Obj(map), Some(grace)) = (&mut o, self.grace_ms) {
            map.insert("graceMs".to_string(), Json::Int(grace));
        }
        o
    }

    fn base_json(&self) -> Json {
        Json::obj([
            ("id", Json::from(&self.id)),
            (
                "kind",
                Json::from(if self.kind == PhaseKind::Act {
                    "act"
                } else {
                    "show"
                }),
            ),
            ("line", Json::from(&self.line)),
            ("ms", Json::Int(self.ms)),
            ("sealed", Json::Bool(self.sealed)),
            ("round", Json::from(self.round)),
            ("rounds", Json::from(self.rounds)),
            ("multiplier", Json::Int(self.multiplier)),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    Target,
    Amount,
    Choice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: String,
    pub kind: ParamKind,
    pub choices: Option<Vec<Choice>>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub default: Option<Value>,
    /// An amount moves in steps of this from `min` (from 0 when there is no `min`).
    pub step: Option<i64>,
}

impl ParamSpec {
    pub fn new(name: &str, kind: ParamKind) -> ParamSpec {
        ParamSpec {
            name: name.to_string(),
            kind,
            choices: None,
            min: None,
            max: None,
            default: None,
            step: None,
        }
    }

    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("name".to_string(), Json::from(&self.name));
        let kind = match self.kind {
            ParamKind::Target => "target",
            ParamKind::Amount => "amount",
            ParamKind::Choice => "choice",
        };
        o.insert("kind".to_string(), Json::from(kind));
        if let Some(choices) = &self.choices {
            let list = choices.iter().map(|c| {
                let mut m = BTreeMap::new();
                m.insert("value".to_string(), Json::from(&c.value));
                m.insert("label".to_string(), Json::from(&c.label));
                if let Some(t) = &c.target {
                    m.insert("target".to_string(), Json::from(t));
                }
                Json::Obj(m)
            });
            o.insert("choices".to_string(), Json::Arr(list.collect()));
        }
        if let Some(v) = self.min {
            o.insert("min".to_string(), Json::Int(v));
        }
        if let Some(v) = self.max {
            o.insert("max".to_string(), Json::Int(v));
        }
        if let Some(v) = &self.default {
            o.insert("default".to_string(), v.to_json());
        }
        if let Some(v) = self.step {
            o.insert("step".to_string(), Json::Int(v));
        }
        Json::Obj(o)
    }
}

/// One thing a seat may do now: the engine's validation, the palette and agents all read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionSpec {
    pub kind: String,
    pub label: String,
    pub keys: String,
    pub group: String,
    pub params: Vec<ParamSpec>,
    pub targets: Option<Vec<String>>,
    pub target_labels: Option<BTreeMap<String, String>>,
    /// Why it cannot be done now, when it is listed greyed out.
    pub blocked: Option<String>,
}

impl ActionSpec {
    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("type".to_string(), Json::from(&self.kind));
        o.insert("label".to_string(), Json::from(&self.label));
        o.insert("keys".to_string(), Json::from(&self.keys));
        o.insert("group".to_string(), Json::from(&self.group));
        o.insert(
            "params".to_string(),
            Json::Arr(self.params.iter().map(ParamSpec::to_json).collect()),
        );
        if let Some(t) = &self.targets {
            o.insert("targets".to_string(), Json::arr(t.iter()));
        }
        if let Some(l) = &self.target_labels {
            o.insert(
                "targetLabels".to_string(),
                Json::Obj(l.iter().map(|(k, v)| (k.clone(), Json::from(v))).collect()),
            );
        }
        if let Some(b) = &self.blocked {
            o.insert("blocked".to_string(), Json::from(b));
        }
        Json::Obj(o)
    }
}

/// A parameter's value in an action as sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
}

impl Value {
    pub fn to_json(&self) -> Json {
        match self {
            Value::Str(s) => Json::Str(s.clone()),
            Value::Int(n) => Json::Int(*n),
            Value::Bool(b) => Json::Bool(*b),
        }
    }
}

/// An action as sent: a type and its parameters. Its keys are ordered and its numbers whole, so
/// the game, the log and every replay hold the same thing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub kind: String,
    pub params: BTreeMap<String, Value>,
}

impl Action {
    pub fn new(kind: &str) -> Action {
        Action {
            kind: kind.to_string(),
            params: BTreeMap::new(),
        }
    }

    pub fn with_str(mut self, name: &str, value: &str) -> Action {
        self.params
            .insert(name.to_string(), Value::Str(value.to_string()));
        self
    }

    pub fn with_int(mut self, name: &str, value: i64) -> Action {
        self.params.insert(name.to_string(), Value::Int(value));
        self
    }

    pub fn str(&self, name: &str) -> Option<&str> {
        match self.params.get(name) {
            Some(Value::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        match self.params.get(name) {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Json {
        let mut o: BTreeMap<String, Json> = self
            .params
            .iter()
            .map(|(k, v)| (k.clone(), v.to_json()))
            .collect();
        o.insert("type".to_string(), Json::from(&self.kind));
        Json::Obj(o)
    }

    /// Read an action from JSON. The refusal is what the engine answers a seat that sent it.
    pub fn from_json(json: &Json) -> Result<Action, Refusal> {
        let (Some(o), Some(kind)) = (json.as_obj(), json.get("type").and_then(Json::as_str)) else {
            return Err(Refusal::new("bad action"));
        };
        let mut params = BTreeMap::new();
        for (k, v) in o {
            if k == "type" {
                continue;
            }
            let value = match v {
                Json::Str(s) => Value::Str(s.clone()),
                Json::Int(n) => Value::Int(*n),
                Json::Bool(b) => Value::Bool(*b),
                _ => return Err(Refusal::new(format!("bad {k}"))),
            };
            params.insert(k.clone(), value);
        }
        Ok(Action {
            kind: kind.to_string(),
            params,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub refused: String,
}

impl Refusal {
    pub fn new(why: impl Into<String>) -> Refusal {
        Refusal {
            refused: why.into(),
        }
    }
}

/// Something the presentation plays, at an offset from the start of the phase it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Cue {
    pub kind: String,
    pub at_ms: i64,
    pub ms: i64,
    pub seat: Option<Seat>,
    pub target: Option<String>,
    pub amount: Option<i64>,
    pub text: Option<String>,
    pub data: Option<Json>,
}

impl Cue {
    pub fn new(kind: &str, at_ms: i64, ms: i64) -> Cue {
        Cue {
            kind: kind.to_string(),
            at_ms,
            ms,
            ..Cue::default()
        }
    }

    pub fn seat(mut self, seat: Seat) -> Cue {
        self.seat = Some(seat);
        self
    }

    pub fn target(mut self, target: impl Into<String>) -> Cue {
        self.target = Some(target.into());
        self
    }

    pub fn amount(mut self, amount: i64) -> Cue {
        self.amount = Some(amount);
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Cue {
        self.text = Some(text.into());
        self
    }

    pub fn data(mut self, data: Json) -> Cue {
        self.data = Some(data);
        self
    }

    pub fn to_json(&self) -> Json {
        let mut o = BTreeMap::new();
        o.insert("kind".to_string(), Json::from(&self.kind));
        o.insert("atMs".to_string(), Json::Int(self.at_ms));
        o.insert("ms".to_string(), Json::Int(self.ms));
        if let Some(s) = self.seat {
            o.insert("seat".to_string(), Json::from(s));
        }
        if let Some(t) = &self.target {
            o.insert("target".to_string(), Json::from(t));
        }
        if let Some(a) = self.amount {
            o.insert("amount".to_string(), Json::Int(a));
        }
        if let Some(t) = &self.text {
            o.insert("text".to_string(), Json::from(t));
        }
        if let Some(d) = &self.data {
            o.insert("data".to_string(), d.clone());
        }
        Json::Obj(o)
    }
}

pub fn cues_json(cues: &[Cue]) -> Json {
    Json::Arr(cues.iter().map(Cue::to_json).collect())
}

/// A seat as every table shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeatView {
    pub seat: Seat,
    pub name: String,
    pub bot: bool,
    pub score: i64,
    pub rank: usize,
    /// Present and connected. An idle seat is played by the game's default.
    pub live: bool,
}

/// What one seat (or a spectator, None) may see. This is the agent's input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub game: String,
    pub heat: String,
    pub me: Option<Seat>,
    pub phase: PhaseSpec,
    pub ms_in: i64,
    pub ms_left: i64,
    pub seats: Vec<SeatView>,
    /// How many places are paid.
    pub paid: usize,
    pub legal: Vec<ActionSpec>,
    pub table: Json,
}

impl View {
    pub fn to_json(&self) -> Json {
        let seats = self.seats.iter().map(|s| {
            Json::obj([
                ("seat", Json::from(s.seat)),
                ("name", Json::from(&s.name)),
                ("bot", Json::Bool(s.bot)),
                ("score", Json::Int(s.score)),
                ("rank", Json::from(s.rank)),
                ("live", Json::Bool(s.live)),
            ])
        });
        Json::obj([
            ("v", Json::Int(1)),
            ("game", Json::from(&self.game)),
            ("heat", Json::from(&self.heat)),
            ("me", Json::from(self.me)),
            ("phase", self.phase.to_json()),
            ("msIn", Json::Int(self.ms_in)),
            ("msLeft", Json::Int(self.ms_left)),
            ("seats", Json::Arr(seats.collect())),
            ("paid", Json::from(self.paid)),
            (
                "legal",
                Json::Arr(self.legal.iter().map(ActionSpec::to_json).collect()),
            ),
            ("table", self.table.clone()),
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatRange {
    pub min: usize,
    pub max: usize,
    pub default: usize,
}

/// A game's own settlement at a table that pays a pot, not places (POKER-HEADSUP §6). When a
/// heat's terminal state carries one, the table layer emits `TableInput::SettlePot` with it —
/// the pool is divided as the game says, the rake charged on `pot`, the chips that changed
/// hands. None for a game that settles by place, and the `Settle` input stays as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashOut {
    /// The raked base: the chips that changed hands (committed chips of both seats after
    /// unmatched bets returned). 0 returns every buy-in in full.
    pub pot: u128,
    /// Each seat's payout before the rake lands: its uncommitted stack plus its share of the
    /// pot. Sums to the pool.
    pub gross: Vec<u128>,
    /// Each seat's share of `pot`: the weights the table layer denominates the rake's cost to
    /// payouts in — the rake is charged out of the pot, against the seats that take it. Sums
    /// to `pot`.
    pub pot_shares: Vec<u128>,
    /// Each seat's contribution into `pot`: the weights `rake_by_seat` is denominated in — the
    /// seat's own record of the rake its committed chips funded. Sums to `pot`.
    pub weights: Vec<u128>,
}

/// A game. Pure and deterministic: the same config, actions and randomness give the same state on
/// every machine. Strategy presets are not part of it: a table's house strategy is the chain's own
/// (`chain/skill/src/house.rs`).
pub trait GameModule {
    type State: Clone;

    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// One line that explains the contest rule.
    fn pitch(&self) -> &'static str;
    fn seats(&self) -> SeatRange;
    /// Validate options and fill defaults.
    fn configure(&self, options: &Json) -> Result<Json, String>;
    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<Self::State, String>;
    fn phase(&self, state: &Self::State) -> PhaseSpec;
    fn legal(&self, state: &Self::State, seat: Seat) -> Vec<ActionSpec>;
    /// Apply one action in an act phase. Never draws randomness.
    fn apply(
        &self,
        state: &Self::State,
        seat: Seat,
        action: &Action,
        ms_in: i64,
    ) -> Result<Self::State, Refusal>;
    /// What an idle seat does when an act phase ends with nothing from it.
    fn idle(&self, state: &Self::State, seat: Seat) -> Vec<Action>;
    /// End the current phase: resolve it, draw what it needs, and return the next state and what to play.
    fn advance(&self, state: &Self::State, rng: &mut Rng) -> (Self::State, Vec<Cue>);
    fn view(&self, state: &Self::State, seat: Option<Seat>) -> Json;
    fn scores(&self, state: &Self::State) -> Vec<i64>;
    fn done(&self, state: &Self::State) -> bool;
    /// How many places this game pays at a table of `seats`: 1, 2 or 3. None takes the default.
    fn paid(&self, _seats: usize) -> Option<u8> {
        None
    }
    /// Whether `seat` has sent all it can in the current act phase. None: a phase always runs its clock.
    fn ready(&self, _state: &Self::State, _seat: Seat) -> Option<bool> {
        None
    }
    /// A key for each seat that orders seats level on score: the higher key ranks first, and
    /// only seats level on both share a place. None: level scores share.
    fn tiebreak(&self, _state: &Self::State) -> Option<Vec<i64>> {
        None
    }
    /// The whole state as JSON, for conformance checks and state hashes.
    fn state_json(&self, state: &Self::State) -> Json;
    /// The game's own settlement once the heat is over, where it pays a pot rather than places
    /// (POKER-HEADSUP §6). None for a game that settles by place.
    fn cash_out(&self, _state: &Self::State) -> Option<CashOut> {
        None
    }
}
