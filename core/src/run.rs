//! A heat's rules stepped with no clock: apply actions, close the phase, advance. The live heat
//! and the replay both drive this one type, so a replay cannot drift from what was played.
use crate::api::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, ParamKind, PhaseKind, PhaseSpec, Refusal,
    Seat, Value,
};
use crate::rng::{Rng, Seed};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

pub fn validate_config<G: GameModule>(game: &G, config: &HeatConfig) -> Result<(), String> {
    if config.game != game.id() {
        return Err(format!("config is for {}, not {}", config.game, game.id()));
    }
    let range = game.seats();
    if config.seats < range.min || config.seats > range.max {
        return Err(format!(
            "{} seats {} to {}, got {}",
            game.id(),
            range.min,
            range.max,
            config.seats
        ));
    }
    let b = config.buy_in.as_bytes();
    if b.is_empty() || !b.iter().all(u8::is_ascii_digit) || (b[0] == b'0' && b.len() > 1) {
        return Err("buyIn is a decimal string of wei".into());
    }
    let bps = &config.payout_bps;
    if bps.is_empty() || bps.len() > config.seats {
        return Err("payoutBps needs 1 to seats entries".into());
    }
    let sum: u64 = bps.iter().map(|&b| b as u64).sum();
    if sum == 0 || sum > 10_000 {
        return Err("payoutBps must sum to between 1 and 10000".into());
    }
    Ok(())
}

/// Why `action` is not one of `legal`, or None when it is.
pub fn check_action(legal: &[ActionSpec], action: &Action) -> Option<String> {
    let mut spec: Option<&ActionSpec> = None;
    for s in legal {
        if s.kind != action.kind {
            continue;
        }
        // A game may list one type twice, once open and once blocked, for different targets.
        if spec.is_none_or(|p| p.blocked.is_some() && s.blocked.is_none()) {
            spec = Some(s);
        }
    }
    let Some(spec) = spec else {
        return Some("not allowed now".into());
    };
    if let Some(blocked) = &spec.blocked {
        return Some(blocked.clone());
    }
    let mut known = 1;
    for p in &spec.params {
        let Some(v) = action.params.get(&p.name) else {
            return Some(format!("needs {}", p.name));
        };
        known += 1;
        let bad = || Some(format!("bad {}", p.name));
        match p.kind {
            ParamKind::Amount => {
                let Value::Int(v) = *v else { return bad() };
                if p.min.is_some_and(|min| v < min) || p.max.is_some_and(|max| v > max) {
                    return bad();
                }
                if let Some(step) = p.step {
                    if step == 0 || (v - p.min.unwrap_or(0)) % step != 0 {
                        return bad();
                    }
                }
            }
            ParamKind::Target => {
                let Value::Str(v) = v else { return bad() };
                if spec.targets.as_ref().is_some_and(|t| !t.contains(v)) {
                    return bad();
                }
            }
            ParamKind::Choice => {
                if let Some(choices) = &p.choices {
                    let text = match v {
                        Value::Str(s) => s.clone(),
                        Value::Int(n) => n.to_string(),
                        Value::Bool(b) => b.to_string(),
                    };
                    if !choices.iter().any(|c| c.value == text) {
                        return bad();
                    }
                }
            }
        }
    }
    if action.params.len() + 1 == known {
        None
    } else {
        Some("unknown parameter".into())
    }
}

fn check_phase(phase: PhaseSpec) -> Result<PhaseSpec, String> {
    if phase.ms < 0 {
        return Err(format!("phase {} lasts {} ms", phase.id, phase.ms));
    }
    Ok(phase)
}

/// No game needs this many phases. A heat that reaches it is a game that never ends.
pub const MAX_PHASES: usize = 100_000;

/// Scores are settled as whole numbers a JavaScript client can also hold exactly.
const MAX_SAFE: i64 = (1 << 53) - 1;

#[derive(Clone)]
pub struct Run<G: GameModule> {
    pub game: G,
    pub config: HeatConfig,
    pub state: G::State,
    pub phase: PhaseSpec,
    /// How many phases have ended. The log keys actions by it.
    pub index: usize,
    pub over: bool,
    /// The seed each round was played with, by round.
    pub seeds: Vec<Option<Seed>>,
    scores_now: Vec<i64>,
    acted: Vec<bool>,
    closed: bool,
    rngs: BTreeMap<u32, Rng>,
    fault: Option<String>,
}

impl<G: GameModule> Run<G> {
    pub fn new(game: G, config: HeatConfig, init: &Seed) -> Result<Run<G>, String> {
        validate_config(&game, &config)?;
        let state = game.init(&config, &mut Rng::from_seed(init))?;
        if game.done(&state) {
            return Err(format!("{} is over before it starts", game.id()));
        }
        let phase = check_phase(game.phase(&state))?;
        let scores_now = read_scores(&game, &config, &state)?;
        let acted = vec![false; config.seats];
        Ok(Run {
            game,
            config,
            state,
            phase,
            index: 0,
            over: false,
            seeds: Vec::new(),
            scores_now,
            acted,
            closed: false,
            rngs: BTreeMap::new(),
            fault: None,
        })
    }

    pub fn scores(&self) -> &[i64] {
        &self.scores_now
    }

    /// Each round's generator as it stands, by round: with the state, all a heat needs to go on.
    pub fn rngs(&self) -> &BTreeMap<u32, Rng> {
        &self.rngs
    }

    pub fn apply(&mut self, seat: Seat, action: &Action, ms_in: i64) -> Option<Refusal> {
        if self.over {
            return Some(Refusal::new("heat over"));
        }
        if self.closed || self.phase.kind != PhaseKind::Act {
            return Some(Refusal::new("closed"));
        }
        if seat >= self.config.seats {
            return Some(Refusal::new("no such seat"));
        }
        if ms_in < 0 || ms_in >= self.phase.ms {
            return Some(Refusal::new("closed"));
        }
        if let Some(why) = check_action(&self.game.legal(&self.state, seat), action) {
            return Some(Refusal::new(why));
        }
        match self.game.apply(&self.state, seat, action, ms_in) {
            Err(refusal) => Some(refusal),
            Ok(next) => {
                self.state = next;
                self.acted[seat] = true;
                self.refresh_scores();
                None
            }
        }
    }

    // A game that scores badly is a bug in the game. The heat ends as a fault at its next advance.
    fn refresh_scores(&mut self) {
        match read_scores(&self.game, &self.config, &self.state) {
            Ok(scores) => self.scores_now = scores,
            Err(why) => self.fault = Some(why),
        }
    }

    /// End the taking of actions: every seat that sent nothing plays the game's idle move.
    pub fn close(&mut self) {
        if self.closed || self.over {
            return;
        }
        self.closed = true;
        if self.phase.kind != PhaseKind::Act {
            return;
        }
        for seat in 0..self.config.seats {
            if self.acted[seat] {
                continue;
            }
            for action in self.game.idle(&self.state, seat) {
                // A refused idle move is a game's bug. Skipping it is the same on every machine.
                if let Ok(next) = self.game.apply(&self.state, seat, &action, self.phase.ms) {
                    self.state = next;
                }
            }
        }
    }

    /// The round whose seed `advance` needs, or None when that round's randomness is already running.
    pub fn seed_needed(&self) -> Option<u32> {
        if self.over || self.rngs.contains_key(&self.phase.round) {
            None
        } else {
            Some(self.phase.round)
        }
    }

    /// Close the phase and move to the next. `seed` is read only when `seed_needed()` is not None.
    pub fn advance(&mut self, seed: Option<&Seed>) -> Result<Vec<Cue>, String> {
        if self.over {
            return Err("heat over".into());
        }
        if self.index >= MAX_PHASES {
            return Err(format!("{} does not end", self.game.id()));
        }
        self.close();
        let round = self.phase.round;
        if let Entry::Vacant(slot) = self.rngs.entry(round) {
            let Some(seed) = seed else {
                return Err(format!("round {round} has no seed"));
            };
            slot.insert(Rng::from_seed(seed));
            let i = round as usize;
            if self.seeds.len() <= i {
                self.seeds.resize(i + 1, None);
            }
            self.seeds[i] = Some(*seed);
        }
        let rng = self
            .rngs
            .get_mut(&round)
            .expect("the round's generator was just set");
        let (state, cues) = self.game.advance(&self.state, rng);
        self.state = state;
        self.index += 1;
        self.closed = false;
        self.acted.fill(false);
        self.refresh_scores();
        if let Some(why) = self.fault.take() {
            return Err(why);
        }
        self.over = self.game.done(&self.state);
        if !self.over {
            self.phase = check_phase(self.game.phase(&self.state))?;
        }
        Ok(cues)
    }
}

fn read_scores<G: GameModule>(
    game: &G,
    config: &HeatConfig,
    state: &G::State,
) -> Result<Vec<i64>, String> {
    let scores = game.scores(state);
    if scores.len() != config.seats {
        return Err(format!(
            "{} scored {} seats of {}",
            game.id(),
            scores.len(),
            config.seats
        ));
    }
    if let Some(s) = scores.iter().find(|s| s.abs() > MAX_SAFE) {
        return Err(format!(
            "{} gave a score that is not a whole number: {}",
            game.id(),
            s
        ));
    }
    Ok(scores)
}
