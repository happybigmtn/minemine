//! The heat engine: seats, the phase clock, actions, views and the result. It owns no timer and
//! never reads a clock: the caller hands it the time, and each call returns the events it caused.
use crate::api::{
    cues_json, Action, Cue, GameModule, HeatConfig, PhaseKind, PhaseSpec, Refusal, Seat, SeatView,
    Value, View,
};
use crate::hash::{hex, Hash};
use crate::json::Json;
use crate::log::{encode_log, hash_log, HeatLog, LoggedAction, LoggedSeat};
use crate::rank::{
    paid_places, payout_for, payout_shares, rank_by, settle_scores, settle_scores_hash,
};
use crate::rng::{Seed, SeedSource};
use crate::run::{validate_config, Run};

/// A house bot's receipt for its buy-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaidSeat {
    pub heat: String,
    pub key: String,
    pub buy_in: String,
    pub seat: usize,
    pub reference: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeatInit {
    pub name: String,
    pub bot: bool,
    pub key: Option<String>,
    /// A heat with a buy-in seats no bot without a receipt.
    pub paid: Option<PaidSeat>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatResult {
    pub scores: Vec<i64>,
    pub ranks: Vec<usize>,
    pub places: Vec<Vec<Seat>>,
    /// Each seat's share of the pool as (basis points, the size of its tie).
    pub shares: Vec<(u32, u32)>,
    pub log: String,
    pub log_hash: Hash,
    /// keccak256 over `settle_scores`, a 32-byte word each.
    pub scores_hash: Hash,
    pub settle_scores: Vec<u128>,
}

impl HeatResult {
    /// As the TypeScript engine's result, with each share as [basis points, tie size].
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("scores", Json::arr(self.scores.iter().copied())),
            ("ranks", Json::arr(self.ranks.iter().copied())),
            (
                "places",
                Json::Arr(
                    self.places
                        .iter()
                        .map(|g| Json::arr(g.iter().copied()))
                        .collect(),
                ),
            ),
            (
                "shares",
                Json::Arr(
                    self.shares
                        .iter()
                        .map(|&(b, n)| Json::arr([b, n]))
                        .collect(),
                ),
            ),
            ("log", Json::from(&self.log)),
            ("logHash", Json::Str(hex(&self.log_hash))),
            ("scoresHash", Json::Str(hex(&self.scores_hash))),
            (
                "settleScores",
                Json::Arr(
                    self.settle_scores
                        .iter()
                        .map(|s| Json::Str(s.to_string()))
                        .collect(),
                ),
            ),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeatEvent {
    /// A phase began. `cues` play from its start. `index` counts the phases that ended before it.
    Phase {
        at: i64,
        phase: PhaseSpec,
        cues: Vec<Cue>,
        index: usize,
    },
    /// A seat's action was accepted. In a sealed phase only that seat may be shown what it was.
    Action {
        at: i64,
        seat: Seat,
        action: Action,
        ms_in: i64,
        sealed: bool,
    },
    /// A round's actions closed and its seed is not known yet. Set the seed, then tick.
    Closed { at: i64, round: u32 },
    Over {
        at: i64,
        cues: Vec<Cue>,
        result: HeatResult,
    },
    /// The game broke its own contract. The heat is over with no result; whoever holds the pool refunds it.
    Fault { at: i64, why: String },
}

impl HeatEvent {
    /// As the TypeScript engine's event. `Fault` has no counterpart there.
    pub fn to_json(&self) -> Json {
        match self {
            HeatEvent::Phase {
                at, phase, cues, ..
            } => Json::obj([
                ("t", Json::from("phase")),
                ("at", Json::Int(*at)),
                ("phase", phase.to_json()),
                ("cues", cues_json(cues)),
            ]),
            HeatEvent::Action {
                at,
                seat,
                action,
                ms_in,
                sealed,
            } => Json::obj([
                ("t", Json::from("action")),
                ("at", Json::Int(*at)),
                ("seat", Json::from(*seat)),
                ("action", action.to_json()),
                ("msIn", Json::Int(*ms_in)),
                ("sealed", Json::Bool(*sealed)),
            ]),
            HeatEvent::Closed { at, round } => Json::obj([
                ("t", Json::from("closed")),
                ("at", Json::Int(*at)),
                ("round", Json::from(*round)),
            ]),
            HeatEvent::Over { at, cues, result } => Json::obj([
                ("t", Json::from("over")),
                ("at", Json::Int(*at)),
                ("cues", cues_json(cues)),
                ("result", result.to_json()),
            ]),
            HeatEvent::Fault { at, why } => Json::obj([
                ("t", Json::from("fault")),
                ("at", Json::Int(*at)),
                ("why", Json::from(why)),
            ]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatStatus {
    Lobby,
    Play,
    Seed,
    Over,
}

/// The kind of the cue the engine emits when a seat's action is accepted.
pub const ACT_CUE: &str = "act";

/// The cue for an accepted action as `viewer` may see it. In a sealed phase other seats learn
/// only that the seat acted. None for an event that is not an action.
pub fn action_cue(event: &HeatEvent, viewer: Option<Seat>) -> Option<Cue> {
    let HeatEvent::Action {
        seat,
        action,
        ms_in,
        sealed,
        ..
    } = event
    else {
        return None;
    };
    let mut cue = Cue::new(ACT_CUE, *ms_in, 0).seat(*seat);
    if *sealed && viewer != Some(*seat) {
        return Some(cue);
    }
    cue.text = Some(action.kind.clone());
    if let Some(Value::Str(t)) = action.params.get("target") {
        cue.target = Some(t.clone());
    }
    if let Some(Value::Int(a)) = action.params.get("amount") {
        cue.amount = Some(*a);
    }
    cue.data = Some(action.to_json());
    Some(cue)
}

fn still(id: &str, line: &str) -> PhaseSpec {
    PhaseSpec {
        id: id.into(),
        kind: PhaseKind::Show,
        line: line.into(),
        ms: 0,
        sealed: false,
        round: 0,
        rounds: 0,
        multiplier: 1,
        part: None,
        grace_ms: None,
    }
}

/// What a view's phase is before the heat starts.
pub fn lobby_phase() -> PhaseSpec {
    still("lobby", "GET READY")
}

/// What a view's phase is after the heat ends.
pub fn over_phase() -> PhaseSpec {
    still("over", "HEAT OVER")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seated {
    name: String,
    bot: bool,
    key: String,
    live: bool,
}

#[derive(Clone)]
pub struct Heat<G: GameModule> {
    pub id: String,
    conf: HeatConfig,
    status: HeatStatus,
    result: Option<HeatResult>,
    fault: Option<String>,
    seeds: SeedSource,
    /// When an act phase whose live seats are all ready ends, ahead of its clock.
    early_end: Option<i64>,
    seated: Vec<Seated>,
    game: G,
    run: Option<Run<G>>,
    phase_start: i64,
    init_seed: Option<Seed>,
    last_ms_in: i64,
    actions: Vec<LoggedAction>,
    queue: Vec<HeatEvent>,
}

impl<G: GameModule + Clone> Heat<G> {
    /// `config.options` goes through the game's `configure`, so the heat and its log hold the filled-in options.
    pub fn new(
        game: G,
        id: impl Into<String>,
        config: HeatConfig,
        seeds: SeedSource,
    ) -> Result<Heat<G>, String> {
        let options = game.configure(&config.options)?;
        let conf = HeatConfig { options, ..config };
        validate_config(&game, &conf)?;
        Ok(Heat {
            id: id.into(),
            conf,
            status: HeatStatus::Lobby,
            result: None,
            fault: None,
            seeds,
            early_end: None,
            seated: Vec::new(),
            game,
            run: None,
            phase_start: 0,
            init_seed: None,
            last_ms_in: 0,
            actions: Vec::new(),
            queue: Vec::new(),
        })
    }

    pub fn game(&self) -> &G {
        &self.game
    }

    pub fn config(&self) -> &HeatConfig {
        &self.conf
    }

    pub fn status(&self) -> HeatStatus {
        self.status
    }

    /// Set when the heat is over and did not fault.
    pub fn result(&self) -> Option<&HeatResult> {
        self.result.as_ref()
    }

    /// Why the heat ended without a result, when the game broke its contract.
    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    /// Whether seats cost MINE. A practice heat's bots are free; a staked heat's bots must have paid.
    pub fn staked(&self) -> bool {
        self.conf.buy_in != "0"
    }

    fn unpaid(&self, seat: &SeatInit) -> Option<&'static str> {
        let Some(paid) = &seat.paid else {
            return Some("bot has not paid");
        };
        if paid.heat != self.id || paid.buy_in != self.conf.buy_in {
            return Some("bot paid for another heat");
        }
        if paid.key.is_empty() || seat.key.as_deref() != Some(paid.key.as_str()) {
            return Some("bot paid with another key");
        }
        if paid.reference.is_empty() {
            return Some("bot has not paid");
        }
        if self.seated.iter().any(|s| s.key == paid.key) {
            return Some("bot is already seated");
        }
        None
    }

    /// Take the next free seat.
    pub fn join(&mut self, seat: SeatInit) -> Result<Seat, Refusal> {
        if self.status != HeatStatus::Lobby {
            return Err(Refusal::new("already started"));
        }
        if self.seated.len() >= self.conf.seats {
            return Err(Refusal::new("full"));
        }
        if seat.bot && self.staked() {
            if let Some(why) = self.unpaid(&seat) {
                return Err(Refusal::new(why));
            }
        }
        self.seated.push(Seated {
            name: seat.name,
            bot: seat.bot,
            key: seat.key.unwrap_or_default(),
            live: true,
        });
        Ok(self.seated.len() - 1)
    }

    pub fn seats_taken(&self) -> usize {
        self.seated.len()
    }

    pub fn full(&self) -> bool {
        self.seated.len() == self.conf.seats
    }

    /// Close the empty seats, so the heat plays with the seats taken. The split becomes
    /// `payout_bps`, or the game's for that many seats. Refused below the game's minimum.
    pub fn trim(&mut self, payout_bps: Option<&[u32]>) -> Option<Refusal> {
        if self.status != HeatStatus::Lobby {
            return Some(Refusal::new("already started"));
        }
        let seats = self.seated.len();
        if seats == self.conf.seats {
            return None;
        }
        let min = self.game.seats().min;
        if seats < min {
            return Some(Refusal::new(format!(
                "{} needs {} seats",
                self.game.id(),
                min
            )));
        }
        let payout_bps = match payout_bps {
            Some(bps) => bps.to_vec(),
            None => match payout_for(&self.game, seats) {
                Ok(bps) => bps,
                Err(why) => return Some(Refusal::new(why)),
            },
        };
        let config = HeatConfig {
            seats,
            payout_bps,
            ..self.conf.clone()
        };
        if let Err(why) = validate_config(&self.game, &config) {
            return Some(Refusal::new(why));
        }
        self.conf = config;
        None
    }

    /// Mark a seat present or away. An away seat keeps its place and is played by the game's idle
    /// move. `now` lets a phase that was waiting only on that seat end at once.
    pub fn set_live(&mut self, seat: Seat, live: bool, now: Option<i64>) -> Vec<HeatEvent> {
        match self.seated.get_mut(seat) {
            Some(s) if s.live != live => s.live = live,
            _ => return Vec::new(),
        }
        let Some(now) = now else { return Vec::new() };
        self.ready_check(now.max(self.phase_start));
        self.tick(now)
    }

    pub fn start(&mut self, now: i64) -> Result<Vec<HeatEvent>, String> {
        if self.status != HeatStatus::Lobby {
            return Err("already started".into());
        }
        if !self.full() {
            return Err(format!(
                "{} of {} seats are taken",
                self.seated.len(),
                self.conf.seats
            ));
        }
        let init = self.seeds.init();
        let run = Run::new(self.game.clone(), self.conf.clone(), &init)?;
        self.queue.push(HeatEvent::Phase {
            at: now,
            phase: run.phase.clone(),
            cues: Vec::new(),
            index: 0,
        });
        self.init_seed = Some(init);
        self.run = Some(run);
        self.status = HeatStatus::Play;
        self.phase_start = now;
        self.ready_check(now);
        // Only a first phase that every seat is already ready for ends at the start.
        Ok(if self.early_end.is_some() {
            self.tick(now)
        } else {
            std::mem::take(&mut self.queue)
        })
    }

    /// Supply a round's seed, as the chain does when consensus fixes it. Then `tick`.
    pub fn set_round_seed(&mut self, round: u32, seed: Seed) -> bool {
        self.seeds.set_round(round, seed)
    }

    /// How many phases have ended.
    pub fn phase_index(&self) -> usize {
        self.run.as_ref().map_or(0, |r| r.index)
    }

    /// When the current phase ends: its clock, or sooner once every live seat is ready.
    fn phase_end(&self) -> i64 {
        self.early_end
            .unwrap_or(self.phase_start + self.run.as_ref().map_or(0, |r| r.phase.ms))
    }

    /// End the act phase at `at` if no live seat has anything left to send: at once, or the
    /// phase's grace later, and an action inside the grace pushes the end on again.
    fn ready_check(&mut self, at: i64) {
        let Some(run) = &self.run else { return };
        if self.status != HeatStatus::Play || run.phase.kind != PhaseKind::Act {
            return;
        }
        let grace = run.phase.grace_ms.unwrap_or(0);
        if self.early_end.is_some() && grace <= 0 {
            return;
        }
        let clock = self.phase_start + run.phase.ms;
        if at >= clock {
            return;
        }
        // A game without `ready` answers None for every seat, and its phases run their clock even with every seat away.
        if self.game.ready(&run.state, 0).is_none() {
            return;
        }
        for (seat, s) in self.seated.iter().enumerate() {
            if s.live && self.game.ready(&run.state, seat) != Some(true) {
                // A seat that took its choice back inside the grace holds the phase open again.
                if grace > 0 {
                    self.early_end = None;
                }
                return;
            }
        }
        self.early_end = Some(clock.min(at + grace));
    }

    /// Whether actions are still taken: before the clock, and before an early end.
    fn open(&self, now: i64) -> bool {
        match self.early_end {
            None => true,
            Some(end) => {
                self.run
                    .as_ref()
                    .and_then(|r| r.phase.grace_ms)
                    .unwrap_or(0)
                    > 0
                    && now < end
            }
        }
    }

    /// The phase now. Before the start and after the end it is a still phase that takes no actions.
    pub fn phase(&self) -> PhaseSpec {
        match (&self.run, self.status) {
            (None, _) | (_, HeatStatus::Lobby) => lobby_phase(),
            (Some(run), HeatStatus::Over) => PhaseSpec {
                round: run.phase.round,
                rounds: run.phase.rounds,
                ..over_phase()
            },
            (Some(run), _) => run.phase.clone(),
        }
    }

    /// When the current phase began, on the caller's clock.
    pub fn phase_started_at(&self) -> i64 {
        self.phase_start
    }

    /// The next time the heat needs a `tick`, or None when it waits on something other than time.
    pub fn next_at(&self) -> Option<i64> {
        (self.status == HeatStatus::Play).then(|| self.phase_end())
    }

    /// The round whose seed the heat is waiting for.
    pub fn seed_wanted(&self) -> Option<u32> {
        if self.status != HeatStatus::Seed {
            return None;
        }
        self.run.as_ref().and_then(Run::seed_needed)
    }

    pub fn scores(&self) -> Vec<i64> {
        self.run
            .as_ref()
            .map_or_else(|| vec![0; self.seated.len()], |r| r.scores().to_vec())
    }

    /// The number of the opening the current phase belongs to: how many rounds had their seed
    /// before the round in play, counting from zero. A game whose every round follows the last
    /// (all but one) has it equal to the round; a game whose rounds are numbered with gaps
    /// (Blackjack on the chain, one round for each moment that draws) has the openings counted
    /// one after another all the same, which is what a seat's chain of links is opened by.
    pub fn opening(&self) -> u32 {
        let Some(run) = &self.run else { return 0 };
        let seeded = run.seeds.iter().flatten().count() as u32;
        let current = run
            .seeds
            .get(run.phase.round as usize)
            .is_some_and(Option::is_some);
        if current {
            seeded.saturating_sub(1)
        } else {
            seeded
        }
    }

    /// The game's tie-break keys for the state as it stands, when the game has any.
    pub fn tiebreak(&self) -> Option<Vec<i64>> {
        self.run.as_ref().and_then(|r| self.game.tiebreak(&r.state))
    }

    /// The game's state, once the heat has started.
    pub fn state(&self) -> Option<&G::State> {
        self.run.as_ref().map(|r| &r.state)
    }

    pub fn run(&self) -> Option<&Run<G>> {
        self.run.as_ref()
    }

    /// Bring the heat to `now`: end every phase whose time is up.
    pub fn tick(&mut self, now: i64) -> Vec<HeatEvent> {
        while self.step(now) {}
        std::mem::take(&mut self.queue)
    }

    /// End the current phase if its time is up. Returns whether a phase ended.
    fn step(&mut self, now: i64) -> bool {
        if self.status != HeatStatus::Play && self.status != HeatStatus::Seed {
            return false;
        }
        let end = self.phase_end();
        if self.status == HeatStatus::Play && now < end {
            return false;
        }
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        run.close();
        let need = run.seed_needed();
        let seed = need.and_then(|r| self.seeds.round(r));
        if let (Some(round), None) = (need, seed) {
            if self.status != HeatStatus::Seed {
                self.status = HeatStatus::Seed;
                self.queue.push(HeatEvent::Closed { at: end, round });
            }
            return false;
        }
        // A phase that waited for its seed starts when the seed came, not when the last one ended.
        let at = if self.status == HeatStatus::Seed {
            now.max(end)
        } else {
            end
        };
        let cues = match run.advance(seed.as_ref()) {
            Ok(cues) => cues,
            Err(why) => return self.fail(at, why),
        };
        let over = run.over;
        let (phase, index) = (run.phase.clone(), run.index);
        self.status = HeatStatus::Play;
        self.phase_start = at;
        self.early_end = None;
        self.last_ms_in = 0;
        if over {
            match self.finish() {
                Ok(result) => {
                    self.status = HeatStatus::Over;
                    self.result = Some(result.clone());
                    self.queue.push(HeatEvent::Over { at, cues, result });
                }
                Err(why) => return self.fail(at, why),
            }
        } else {
            self.ready_check(at);
            self.queue.push(HeatEvent::Phase {
                at,
                phase,
                cues,
                index,
            });
        }
        true
    }

    fn fail(&mut self, at: i64, why: String) -> bool {
        self.status = HeatStatus::Over;
        self.fault = Some(why.clone());
        self.queue.push(HeatEvent::Fault { at, why });
        false
    }

    /// Send one action for a seat at `now`. The refusal is None when it is taken.
    pub fn act(
        &mut self,
        seat: Seat,
        action: &Action,
        now: i64,
    ) -> (Option<Refusal>, Vec<HeatEvent>) {
        let mut events = self.tick(now);
        let refusal = self.take(seat, action, now);
        // The action may have been the last one the phase was waiting for.
        events.extend(self.tick(now));
        (refusal, events)
    }

    fn take(&mut self, seat: Seat, action: &Action, now: i64) -> Option<Refusal> {
        match self.status {
            HeatStatus::Lobby => return Some(Refusal::new("not started")),
            HeatStatus::Over => return Some(Refusal::new("heat over")),
            HeatStatus::Seed => return Some(Refusal::new("closed")),
            HeatStatus::Play => {}
        }
        if !self.open(now) {
            return Some(Refusal::new("closed"));
        }
        let run = self.run.as_mut()?;
        // A clock that steps back must not put an action before one already logged.
        let ms_in = self.last_ms_in.max(now - self.phase_start);
        if let Some(refusal) = run.apply(seat, action, ms_in) {
            return Some(refusal);
        }
        let (index, sealed) = (run.index, run.phase.sealed);
        self.last_ms_in = ms_in;
        self.actions.push(LoggedAction {
            phase: index,
            seat,
            ms_in,
            action: action.clone(),
        });
        self.queue.push(HeatEvent::Action {
            at: self.phase_start + ms_in,
            seat,
            action: action.clone(),
            ms_in,
            sealed,
        });
        self.ready_check(self.phase_start + ms_in);
        None
    }

    fn seat_rail(&self) -> Vec<SeatView> {
        let scores = self.scores();
        let ranks = rank_by(&scores, self.tiebreak().as_deref()).ranks;
        self.seated
            .iter()
            .enumerate()
            .map(|(seat, s)| SeatView {
                seat,
                name: s.name.clone(),
                bot: s.bot,
                score: scores[seat],
                rank: ranks[seat],
                live: s.live,
            })
            .collect()
    }

    /// What `seat` (or a spectator, None) may see at `now`. None before the heat starts.
    pub fn view(&self, seat: Option<Seat>, now: i64) -> Option<View> {
        let run = self.run.as_ref()?;
        let phase = self.phase();
        let ms_in = if self.status == HeatStatus::Play {
            phase.ms.min((now - self.phase_start).max(0))
        } else {
            phase.ms
        };
        let open = self.status == HeatStatus::Play
            && phase.kind == PhaseKind::Act
            && ms_in < phase.ms
            && self.open(now);
        let legal = match seat {
            Some(seat) if open => self.game.legal(&run.state, seat),
            _ => Vec::new(),
        };
        Some(View {
            game: self.game.id().to_string(),
            heat: self.id.clone(),
            me: seat,
            ms_left: phase.ms - ms_in,
            ms_in,
            phase,
            seats: self.seat_rail(),
            paid: paid_places(&self.conf.payout_bps),
            legal,
            table: self.game.view(&run.state, seat),
        })
    }

    /// The heat so far as a log. Complete once the heat is over. None before the heat starts.
    pub fn log(&self) -> Option<HeatLog> {
        let run = self.run.as_ref()?;
        Some(HeatLog {
            heat: self.id.clone(),
            config: self.conf.clone(),
            seats: self
                .seated
                .iter()
                .map(|s| LoggedSeat {
                    name: s.name.clone(),
                    bot: s.bot,
                    key: s.key.clone(),
                })
                .collect(),
            init: self.init_seed?,
            rounds: run.seeds.clone(),
            actions: self.actions.clone(),
        })
    }

    fn finish(&self) -> Result<HeatResult, String> {
        let scores = self.scores();
        let ranking = rank_by(&scores, self.tiebreak().as_deref());
        let log = encode_log(&self.log().ok_or("the heat has not started")?);
        let settle = settle_scores(&scores, self.conf.scheme);
        Ok(HeatResult {
            shares: payout_shares(&ranking.places, &self.conf.payout_bps),
            log_hash: hash_log(&log),
            scores_hash: settle_scores_hash(&settle)?,
            settle_scores: settle,
            log,
            ranks: ranking.ranks,
            places: ranking.places,
            scores,
        })
    }
}
