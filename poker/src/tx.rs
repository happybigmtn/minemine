//! The transcript (§4.6): a completed hand's canonical `mine_core` log plus the rules that let
//! anyone replay it into the terminal settlement. `verify_transcript` runs the log through the
//! same `Run` the engine ran — the `h`-chain inside `HandState` binds every accepted call to
//! the context (`h0` = chain, rules, table, hand, roster), so a transcript moved to another
//! table, hand, or rules version refuses.
#![forbid(unsafe_code)]

use crate::hand::PokerHu;
use crate::state::Terminal;
use mine_core::log::{self, HeatLog};
use mine_core::run::Run;
use mine_core::GameModule;

/// The keccak a call's canonical action bytes take, for the `h` chain's `call_i` list.
pub fn call_hash(canonical: &[u8]) -> mine_core::Hash {
    let mut data = b"poker-call".to_vec();
    data.extend_from_slice(canonical);
    mine_core::keccak256(&data)
}

/// The transcript of a finished hand: the canonical text `mine_core::log::encode_log` writes.
#[derive(Clone, Debug)]
pub struct Transcript(pub String);

impl Transcript {
    /// The transcript's canonical bytes.
    pub fn encode(&self) -> Vec<u8> {
        self.0.as_bytes().to_vec()
    }

    /// Build a transcript from a finished heat's log.
    pub fn of(log: &HeatLog) -> Transcript {
        Transcript(log::encode_log(log))
    }
}

/// Replay a transcript into its terminal settlement (§4.6), through the same `Run` the engine
/// ran. Rejects noncanonical text (`decode_log` re-encodes and compares), a game id that is
/// not `poker-hu`, options that are not a fixed point of `configure`, a seat count the config
/// does not match, an action refused, out of order, or after the end, a missing or unused
/// round seed, and any transcript whose replay does not end in a terminal settlement.
pub fn verify_transcript(bytes: &[u8]) -> Result<Terminal, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "the transcript is not utf8".to_string())?;
    let l = log::decode_log(text)?;
    let game = PokerHu;
    if l.config.game != game.id() {
        return Err(format!("this log is for {}", l.config.game));
    }
    if l.seats.len() != l.config.seats {
        return Err("seat count".into());
    }
    // A live heat only ever holds options the game's configure has filled in, so those are a
    // fixed point of it.
    match game.configure(&l.config.options) {
        Err(why) => return Err(format!("options: {why}")),
        Ok(configured) if configured != l.config.options => {
            return Err("options the game would not have set".into())
        }
        Ok(_) => {}
    }
    let mut run = Run::new(game, l.config.clone(), &l.init)?;
    let mut i = 0;
    while !run.over {
        let mut last = 0;
        while i < l.actions.len() && l.actions[i].phase == run.index {
            let a = &l.actions[i];
            if a.ms_in < last {
                return Err(format!("action {i} is out of order"));
            }
            last = a.ms_in;
            if let Some(refusal) = run.apply(a.seat, &a.action, a.ms_in) {
                return Err(format!("action {i} is refused: {}", refusal.refused));
            }
            i += 1;
        }
        if i < l.actions.len() && l.actions[i].phase < run.index {
            return Err(format!("action {i} is out of order"));
        }
        // Poker's phases are all round 0, so the one posted seed covers every phase.
        let need = run.seed_needed();
        let seed = need.and_then(|r| l.rounds.get(r as usize).copied().flatten());
        if let (Some(r), None) = (need, seed) {
            return Err(format!("round {r} has no seed"));
        }
        run.advance(seed.as_ref())?;
    }
    if i < l.actions.len() {
        return Err("actions after the end".into());
    }
    if run.seeds != l.rounds {
        return Err("seeds the heat never used".into());
    }
    run.state
        .terminal
        .clone()
        .ok_or_else(|| "the transcript is not terminal".into())
}
