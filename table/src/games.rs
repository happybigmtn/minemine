//! The wall between a game crate and everything else (GDD 10.2, invariant 5).
//!
//! A game is a Rust crate compiled into the validator's binary. The table layer holds a running
//! heat only through [`Play`], which can take actions, move with the clock, and return scores for
//! its own table. Nothing in it can name an account or an amount of MINE. The catalogue lists
//! every game with the hash of its crate's source, so an agent can check that what it read is
//! what the validators run.
use mine_core::{
    default_payout, Action, GameModule, Hash, Heat, HeatConfig, HeatEvent, HeatStatus, Json,
    Refusal as GameRefusal, Seat, SeatInit, SeedSource,
};
use mine_kernel::GameId;
use mine_roulette::Roulette;

/// A running heat, as the table layer may touch it.
pub trait Play: Send + Sync {
    /// A copy, for the state a block is executed on.
    fn boxed(&self) -> Box<dyn Play>;
    /// Seat the players and begin. `names` are shown at the table.
    fn start(&mut self, names: &[String], now: i64) -> Result<Vec<HeatEvent>, String>;
    /// Move with the clock.
    fn tick(&mut self, now: i64) -> Vec<HeatEvent>;
    /// One seat's action.
    fn act(
        &mut self,
        seat: Seat,
        action: &Action,
        now: i64,
    ) -> (Option<GameRefusal>, Vec<HeatEvent>);
    /// Give a round its seed. False if it already had one.
    fn set_round_seed(&mut self, round: u32, seed: Hash) -> bool;
    /// Each seat's score now.
    fn scores(&self) -> Vec<i64>;
    /// Where the heat stands.
    fn status(&self) -> HeatStatus;
    /// The round the current phase belongs to.
    fn round(&self) -> u32;
    /// Whether the current phase takes actions.
    fn acting(&self) -> bool;
    /// When the current phase began, on the table's clock.
    fn phase_started_at(&self) -> i64;
    /// What one seat, or a spectator, may see.
    fn view(&self, seat: Option<Seat>, now: i64) -> Option<Json>;
    /// The heat as the state root commits to it: status, phase and the game's whole state.
    fn digest(&self) -> Json;
    /// The log of the heat so far, from which anyone replays it.
    fn log(&self) -> Option<String>;
}

impl<G> Play for Heat<G>
where
    G: GameModule + Clone + Send + Sync + 'static,
    G::State: Clone + Send + Sync,
{
    fn boxed(&self) -> Box<dyn Play> {
        Box::new(self.clone())
    }

    fn start(&mut self, names: &[String], now: i64) -> Result<Vec<HeatEvent>, String> {
        for name in names {
            self.join(SeatInit {
                name: name.clone(),
                bot: false,
                key: Some(name.clone()),
                paid: None,
            })
            .map_err(|r| r.refused)?;
        }
        Heat::start(self, now)
    }

    fn tick(&mut self, now: i64) -> Vec<HeatEvent> {
        Heat::tick(self, now)
    }

    fn act(
        &mut self,
        seat: Seat,
        action: &Action,
        now: i64,
    ) -> (Option<GameRefusal>, Vec<HeatEvent>) {
        Heat::act(self, seat, action, now)
    }

    fn set_round_seed(&mut self, round: u32, seed: Hash) -> bool {
        Heat::set_round_seed(self, round, seed)
    }

    fn scores(&self) -> Vec<i64> {
        Heat::scores(self)
    }

    fn status(&self) -> HeatStatus {
        Heat::status(self)
    }

    fn round(&self) -> u32 {
        self.phase().round
    }

    fn acting(&self) -> bool {
        self.status() == HeatStatus::Play && self.phase().kind == mine_core::PhaseKind::Act
    }

    fn phase_started_at(&self) -> i64 {
        Heat::phase_started_at(self)
    }

    fn view(&self, seat: Option<Seat>, now: i64) -> Option<Json> {
        Heat::view(self, seat, now).map(|v| v.to_json())
    }

    fn digest(&self) -> Json {
        Json::obj([
            ("status", Json::from(format!("{:?}", self.status()))),
            ("phaseIndex", Json::from(self.phase_index())),
            ("phaseStartedAt", Json::Int(Heat::phase_started_at(self))),
            (
                "state",
                self.state()
                    .map(|s| self.game().state_json(s))
                    .unwrap_or(Json::Null),
            ),
        ])
    }

    fn log(&self) -> Option<String> {
        Heat::log(self).map(|l| mine_core::encode_log(&l))
    }
}

/// How long each part of a round lasts at a table (GDD section 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// Betting.
    pub act_ms: i64,
    /// The show phase the result arrives under: the wheel.
    pub show_ms: i64,
    /// Paying.
    pub pay_ms: i64,
}

/// How a game makes a heat: the table's number, the heat's config and its own seed.
type Make = fn(u64, HeatConfig, Hash) -> Result<Box<dyn Play>, String>;

/// One game of the catalogue.
pub struct Game {
    /// Its number, as the kernel suspends it by.
    pub id: GameId,
    /// Its name in a heat's config.
    pub name: &'static str,
    /// One line for a person.
    pub pitch: &'static str,
    /// The fewest and the most seats it plays with.
    pub seats: (usize, usize),
    /// How many times a heat of it opens: one link of each seat's chain for each.
    pub openings: u32,
    /// The least a seat's score can change by in one round. A seat that misses an opening is
    /// given exactly this for the round (GDD 10.5, "A missed opening").
    pub worst_round: i64,
    /// The hash of the crate's source, as built into this binary.
    pub source_hash: &'static str,
    /// Its rules as text, for the chain's description.
    pub rules: &'static str,
    /// The options it is played with at a table of this timing.
    pub options: fn(Timing) -> Json,
    make: Make,
}

impl Game {
    /// A heat of this game for a table. The config's split of the pool is the default for the
    /// number of seats: the best three share it (GDD section 1).
    pub fn heat(
        &self,
        table: u64,
        seats: usize,
        buy_in: u128,
        timing: Timing,
        init: Hash,
    ) -> Result<Box<dyn Play>, String> {
        let config = HeatConfig {
            game: self.name.to_string(),
            seats,
            buy_in: buy_in.to_string(),
            payout_bps: default_payout(seats),
            scheme: None,
            heats: None,
            tally: None,
            room: None,
            options: (self.options)(timing),
        };
        (self.make)(table, config, init)
    }
}

fn fixed(init: Hash) -> SeedSource {
    SeedSource::Fixed {
        init,
        rounds: Vec::new(),
    }
}

fn roulette_options(t: Timing) -> Json {
    Json::obj([
        ("betMs", Json::Int(t.act_ms)),
        ("spinMs", Json::Int(t.show_ms)),
        ("payMs", Json::Int(t.pay_ms)),
    ])
}

fn make_roulette(table: u64, config: HeatConfig, init: Hash) -> Result<Box<dyn Play>, String> {
    Ok(Box::new(Heat::new(
        Roulette,
        table.to_string(),
        config,
        fixed(init),
    )?))
}

/// Roulette's number in the catalogue.
pub const ROULETTE: GameId = GameId(1);

const ROULETTE_RULES: &str = "Roulette. Six spins that count x1, x1, x2, x2, x3, x3. Each spin every seat is dealt 1,000 chips and has nine seconds to place them, in units of 200 and at most 600 on a spot. A winning spot pays what its largest bet would have returned alone, shared among the bets on it in proportion to their chips. A bet that joins a taken spot in the last three seconds loses a quarter of itself. Unspent chips are gone at the close. The score is the chips won, times the spin's multiplier. The best three scores share the pool.";

static CATALOGUE: &[Game] = &[
    Game {
        id: ROULETTE,
        name: "roulette",
        pitch: mine_roulette::PITCH,
        seats: (2, 8),
        openings: 6,
        worst_round: 0,
        source_hash: env!("MINE_ROULETTE_SOURCE_HASH"),
        rules: ROULETTE_RULES,
        options: roulette_options,
        make: make_roulette,
    },
    #[cfg(feature = "testgames")]
    Game {
        id: testgame::BREAKS,
        name: "breaks",
        pitch: "A game that breaks its contract in a chosen round. For tests only.",
        seats: (2, 8),
        openings: 4,
        worst_round: 0,
        source_hash: "test",
        rules: "For tests only.",
        options: testgame::options,
        make: testgame::make,
    },
];

/// The hash of the engine's source, as built into this binary.
pub const ENGINE_SOURCE_HASH: &str = env!("MINE_CORE_SOURCE_HASH");

/// Every game compiled into this binary.
pub fn catalogue() -> &'static [Game] {
    CATALOGUE
}

/// One game by its number.
pub fn game(id: GameId) -> Option<&'static Game> {
    CATALOGUE.iter().find(|g| g.id == id)
}

/// A game that scores a point for each `tap` and breaks its contract when told to, so that the
/// fault rule (invariant 8) can be tested on a real heat.
#[cfg(feature = "testgames")]
pub mod testgame {
    use super::*;
    use mine_core::{ActionSpec, Cue, PhaseKind, PhaseSpec, Rng, SeatRange};

    /// Its number.
    pub const BREAKS: GameId = GameId(9_000);

    /// Four rounds of one act phase and one show phase. A seat may `tap` once a round for a point
    /// and anyone may `break`, which makes the next advance return the wrong number of scores.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Breaks;

    /// Its state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BreaksState {
        seats: usize,
        round: u32,
        show: bool,
        scores: Vec<i64>,
        tapped: Vec<bool>,
        broken: bool,
        act_ms: i64,
        show_ms: i64,
    }

    pub(super) fn options(t: Timing) -> Json {
        Json::obj([
            ("actMs", Json::Int(t.act_ms)),
            ("showMs", Json::Int(t.show_ms + t.pay_ms)),
        ])
    }

    pub(super) fn make(
        table: u64,
        config: HeatConfig,
        init: Hash,
    ) -> Result<Box<dyn Play>, String> {
        Ok(Box::new(Heat::new(
            Breaks,
            table.to_string(),
            config,
            fixed(init),
        )?))
    }

    impl GameModule for Breaks {
        type State = BreaksState;

        fn id(&self) -> &'static str {
            "breaks"
        }
        fn name(&self) -> &'static str {
            "Breaks"
        }
        fn pitch(&self) -> &'static str {
            "For tests only."
        }
        fn seats(&self) -> SeatRange {
            SeatRange {
                min: 2,
                max: 8,
                default: 8,
            }
        }
        fn configure(&self, options: &Json) -> Result<Json, String> {
            Ok(options.clone())
        }
        fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<BreaksState, String> {
            let ms = |key: &str| {
                config
                    .options
                    .get(key)
                    .and_then(Json::as_int)
                    .unwrap_or(1000)
            };
            Ok(BreaksState {
                seats: config.seats,
                round: 0,
                show: false,
                scores: vec![0; config.seats],
                tapped: vec![false; config.seats],
                broken: false,
                act_ms: ms("actMs"),
                show_ms: ms("showMs"),
            })
        }
        fn phase(&self, s: &BreaksState) -> PhaseSpec {
            let (id, kind, ms) = if s.show {
                ("show", PhaseKind::Show, s.show_ms)
            } else {
                ("act", PhaseKind::Act, s.act_ms)
            };
            PhaseSpec {
                id: id.into(),
                kind,
                line: String::new(),
                ms,
                sealed: false,
                round: s.round,
                rounds: 4,
                multiplier: 1,
            }
        }
        fn legal(&self, s: &BreaksState, _: Seat) -> Vec<ActionSpec> {
            if s.show {
                return Vec::new();
            }
            ["tap", "break"]
                .iter()
                .map(|kind| ActionSpec {
                    kind: kind.to_string(),
                    label: kind.to_string(),
                    keys: String::new(),
                    group: String::new(),
                    params: Vec::new(),
                    targets: None,
                    target_labels: None,
                    blocked: None,
                })
                .collect()
        }
        fn apply(
            &self,
            s: &BreaksState,
            seat: Seat,
            action: &Action,
            _: i64,
        ) -> Result<BreaksState, GameRefusal> {
            let mut next = s.clone();
            match action.kind.as_str() {
                "tap" if !s.tapped[seat] => next.tapped[seat] = true,
                "break" => next.broken = true,
                _ => return Err(GameRefusal::new("not now")),
            }
            Ok(next)
        }
        fn idle(&self, _: &BreaksState, _: Seat) -> Vec<Action> {
            Vec::new()
        }
        fn advance(&self, s: &BreaksState, rng: &mut Rng) -> (BreaksState, Vec<Cue>) {
            let mut next = s.clone();
            if s.show {
                next.show = false;
                next.round += 1;
                next.tapped = vec![false; s.seats];
            } else {
                // One draw a round, so that the round needs its seed like a real game's.
                let lucky = rng.int(s.seats as u64) as usize;
                for seat in 0..s.seats {
                    if s.tapped[seat] {
                        next.scores[seat] += if seat == lucky { 3 } else { 1 };
                    }
                }
                next.show = true;
            }
            (next, Vec::new())
        }
        fn view(&self, s: &BreaksState, _: Option<Seat>) -> Json {
            self.state_json(s)
        }
        fn scores(&self, s: &BreaksState) -> Vec<i64> {
            if s.broken && s.show {
                // The broken contract: one score too few.
                return s.scores[1..].to_vec();
            }
            s.scores.clone()
        }
        fn done(&self, s: &BreaksState) -> bool {
            s.round >= 4
        }
        fn state_json(&self, s: &BreaksState) -> Json {
            Json::obj([
                ("round", Json::from(s.round)),
                ("show", Json::Bool(s.show)),
                ("scores", Json::arr(s.scores.iter().copied())),
                ("tapped", Json::arr(s.tapped.iter().copied())),
                ("broken", Json::Bool(s.broken)),
            ])
        }
    }
}
