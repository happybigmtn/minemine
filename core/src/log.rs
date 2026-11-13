//! The action log: everything needed to play a heat again, with one canonical text and one hash.
use crate::api::{Action, GameModule, HeatConfig, Scheme, Seat, Tally};
use crate::hash::{hex, keccak256, parse_seed, Hash};
use crate::json::Json;
use crate::rank::{paid_places, payout_shares, rank_by, settle_scores, settle_scores_hash};
use crate::rng::Seed;
use crate::run::Run;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedSeat {
    pub name: String,
    pub bot: bool,
    /// The seat's key, or "" in practice play.
    pub key: String,
}

/// One accepted action: the phase it was sent in (counted from 0), the seat, ms into that phase, the action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedAction {
    pub phase: usize,
    pub seat: Seat,
    pub ms_in: i64,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeatLog {
    pub heat: String,
    pub config: HeatConfig,
    pub seats: Vec<LoggedSeat>,
    pub init: Seed,
    /// Each round's seed, by round.
    pub rounds: Vec<Option<Seed>>,
    pub actions: Vec<LoggedAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayResult {
    pub scores: Vec<i64>,
    pub ranks: Vec<usize>,
    pub places: Vec<Vec<Seat>>,
    /// Each seat's share of the pool as (basis points, the size of its tie).
    pub shares: Vec<(u32, u32)>,
    pub paid: usize,
    pub scores_hash: Hash,
    /// Each round's scores as the round ended.
    pub round_scores: Vec<Vec<i64>>,
}

fn seed_json(seed: &Option<Seed>) -> Json {
    seed.map_or(Json::Null, |s| Json::Str(hex(&s)))
}

pub fn encode_log(log: &HeatLog) -> String {
    Json::obj([
        ("v", Json::Int(1)),
        ("heat", Json::from(&log.heat)),
        ("config", log.config.to_json()),
        (
            "seats",
            Json::Arr(
                log.seats
                    .iter()
                    .map(|s| {
                        Json::Arr(vec![
                            Json::from(&s.name),
                            Json::Int(s.bot as i64),
                            Json::from(&s.key),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("init", Json::Str(hex(&log.init))),
        (
            "rounds",
            Json::Arr(log.rounds.iter().map(seed_json).collect()),
        ),
        (
            "actions",
            Json::Arr(
                log.actions
                    .iter()
                    .map(|a| {
                        Json::Arr(vec![
                            Json::from(a.phase),
                            Json::from(a.seat),
                            Json::Int(a.ms_in),
                            a.action.to_json(),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
    .canonical()
}

fn bad<T>(what: impl AsRef<str>) -> Result<T, String> {
    Err(format!("bad log: {}", what.as_ref()))
}

fn index(v: &Json) -> Option<usize> {
    v.as_int().and_then(|n| usize::try_from(n).ok())
}

/// Parse a log's text. Refuses anything that is not exactly what `encode_log` writes.
pub fn decode_log(text: &str) -> Result<HeatLog, String> {
    let Ok(raw) = Json::parse(text) else {
        return bad("not JSON");
    };
    if raw.get("v") != Some(&Json::Int(1)) {
        return bad("version");
    }
    let Some(heat) = raw.get("heat").and_then(Json::as_str) else {
        return bad("heat");
    };
    let config = (|| {
        let c = raw.get("config")?;
        c.as_obj()?;
        let payout_bps = c
            .get("payoutBps")?
            .as_arr()?
            .iter()
            .map(|b| b.as_int().and_then(|n| u32::try_from(n).ok()))
            .collect::<Option<Vec<u32>>>()?;
        let room = match c.get("room")? {
            Json::Null => None,
            Json::Str(s) => Some(s.clone()),
            _ => return None,
        };
        let options = c.get("options")?;
        options.as_obj()?;
        Some(HeatConfig {
            game: c.get("game")?.as_str()?.to_string(),
            seats: index(c.get("seats")?)?,
            buy_in: c.get("buyIn")?.as_str()?.to_string(),
            payout_bps,
            scheme: None,
            heats: None,
            tally: None,
            room,
            options: options.clone(),
        })
    })();
    let Some(mut config) = config else {
        return bad("config");
    };
    let c = &raw["config"];
    if let Some(s) = c.get("scheme") {
        match s.as_str().and_then(Scheme::parse) {
            Some(s) => config.scheme = Some(s),
            None => return bad("scheme"),
        }
    }
    if let Some(h) = c.get("heats") {
        match h.as_int() {
            Some(h) if h >= 1 => config.heats = Some(h),
            _ => return bad("heats"),
        }
    }
    if let Some(t) = c.get("tally") {
        match t.as_str().and_then(Tally::parse) {
            Some(t) => config.tally = Some(t),
            None => return bad("tally"),
        }
    }
    let (Some(seats), Some(rounds), Some(actions)) = (
        raw.get("seats").and_then(Json::as_arr),
        raw.get("rounds").and_then(Json::as_arr),
        raw.get("actions").and_then(Json::as_arr),
    ) else {
        return bad("shape");
    };
    let Some(init) = raw.get("init").and_then(Json::as_str).and_then(parse_seed) else {
        return bad("init seed");
    };
    let seats = seats.iter().map(|s| {
        let s = s.as_arr()?;
        let bot = match s.get(1)?.as_int()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        Some(LoggedSeat {
            name: s.first()?.as_str()?.to_string(),
            bot,
            key: s.get(2)?.as_str()?.to_string(),
        })
    });
    let Some(seats) = seats.collect::<Option<Vec<_>>>() else {
        return bad("seat");
    };
    let rounds = rounds.iter().map(|r| match r {
        Json::Null => Some(None),
        Json::Str(s) => parse_seed(s).map(Some),
        _ => None,
    });
    let Some(rounds) = rounds.collect::<Option<Vec<_>>>() else {
        return bad("round seed");
    };
    let actions = actions.iter().map(|a| {
        let a = a.as_arr()?;
        if a.len() != 4 {
            return None;
        }
        Some(LoggedAction {
            phase: index(&a[0])?,
            seat: index(&a[1])?,
            ms_in: a[2].as_int()?,
            action: Action::from_json(&a[3]).ok()?,
        })
    });
    let Some(actions) = actions.collect::<Option<Vec<_>>>() else {
        return bad("action");
    };
    let log = HeatLog {
        heat: heat.to_string(),
        config,
        seats,
        init,
        rounds,
        actions,
    };
    if encode_log(&log) != text {
        return bad("not canonical");
    }
    Ok(log)
}

impl std::ops::Index<&str> for Json {
    type Output = Json;
    fn index(&self, key: &str) -> &Json {
        self.get(key).unwrap_or(&Json::Null)
    }
}

/// The hash of a log's canonical text. Settlement carries it next to the scores.
pub fn hash_log(text: &str) -> Hash {
    keccak256(text.as_bytes())
}

/// Play a logged heat again and return what it scores. Fails when the log is not a heat this game
/// could have played: a refused action, an action out of order, a missing or unused seed.
pub fn replay<G: GameModule>(text: &str, game: G) -> Result<ReplayResult, String> {
    let l = decode_log(text)?;
    if l.config.game != game.id() {
        return bad(format!("this log is for {}", l.config.game));
    }
    if l.seats.len() != l.config.seats {
        return bad("seat count");
    }
    // A live heat only ever holds options the game's configure has filled in, so those are a fixed point of it.
    match game.configure(&l.config.options) {
        Err(why) => return bad(format!("options: {why}")),
        Ok(configured) if configured != l.config.options => {
            return bad("options the game would not have set")
        }
        Ok(_) => {}
    }
    let mut run = Run::new(game, l.config.clone(), &l.init)?;
    let mut round_scores = Vec::new();
    let mut i = 0;
    while !run.over {
        let mut last = 0;
        while i < l.actions.len() && l.actions[i].phase == run.index {
            let a = &l.actions[i];
            if a.ms_in < last {
                return bad(format!("action {i} is out of order"));
            }
            last = a.ms_in;
            if let Some(refusal) = run.apply(a.seat, &a.action, a.ms_in) {
                return bad(format!("action {i} is refused: {}", refusal.refused));
            }
            i += 1;
        }
        if i < l.actions.len() && l.actions[i].phase < run.index {
            return bad(format!("action {i} is out of order"));
        }
        let round = run.phase.round;
        let need = run.seed_needed();
        let seed = need.and_then(|r| l.rounds.get(r as usize).copied().flatten());
        if let (Some(r), None) = (need, seed) {
            return bad(format!("round {r} has no seed"));
        }
        run.advance(seed.as_ref())?;
        if run.over || run.phase.round != round {
            round_scores.push(run.scores().to_vec());
        }
    }
    if i < l.actions.len() {
        return bad("actions after the end");
    }
    if run.seeds != l.rounds {
        return bad("seeds the heat never used");
    }
    let scores = run.scores().to_vec();
    let ranking = rank_by(&scores, run.game.tiebreak(&run.state).as_deref());
    Ok(ReplayResult {
        shares: payout_shares(&ranking.places, &l.config.payout_bps),
        paid: paid_places(&l.config.payout_bps),
        scores_hash: settle_scores_hash(&settle_scores(&scores, l.config.scheme))?,
        ranks: ranking.ranks,
        places: ranking.places,
        scores,
        round_scores,
    })
}
