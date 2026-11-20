//! The `GameModule` for heads-up Hold'em (POKER-HEADSUP §4): the phase machine, the per-call
//! validator checks of §4.4, the provisional bounds of §4.5, the disconnect/withhold
//! resolutions of §8 and the terminal settlement of §6. Everything in `HandState` is public;
//! a card secret never enters it.
#![forbid(unsafe_code)]

use crate::rules::{Chips, Play, Round, Settlement, SEATS};
use crate::state::{Cause, Context, HandState, Limits, Phase, Terminal};
use mine_core::api::{CashOut, SeatRange};
use mine_core::{
    Action, ActionSpec, Cue, GameModule, Hash, HeatConfig, Json, ParamKind, ParamSpec, PhaseKind,
    PhaseSpec, Refusal, Rng, Seat,
};
use mine_poker_crypto::{deck, group, key, reveal, shuffle};
use std::collections::BTreeMap;

pub const ID: &str = "poker-hu";
pub const PITCH: &str = "Two seats, one hand: cards under a shared key, settlement by the pot.";

/// The game: a marker — the hand lives entirely in `HandState`.
#[derive(Clone, Copy, Debug, Default)]
pub struct PokerHu;

fn bad(why: impl Into<String>) -> Refusal {
    Refusal::new(why.into())
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    mine_core::hex(bytes)
}

pub(crate) fn unhex(s: &str) -> Result<Vec<u8>, String> {
    mine_core::parse_hex(s).ok_or_else(|| format!("{s} is not 0x hex"))
}

pub(crate) fn hex32(s: &str) -> Result<Hash, String> {
    unhex(s)?
        .try_into()
        .map_err(|_| format!("{s} is not 32 bytes"))
}

pub(crate) fn point_hex(p: &mine_poker_crypto::group::G1) -> String {
    mine_core::hex(&group::point_encode(p))
}

fn dec(s: &str) -> Result<Chips, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{s} is not a decimal"));
    }
    s.parse::<Chips>().map_err(|_| format!("{s} is too big"))
}

fn int_opt(options: &Json, key: &str) -> Result<i64, String> {
    options
        .get(key)
        .and_then(Json::as_int)
        .ok_or_else(|| format!("options needs {key}"))
}

fn spec(kind: &str, params: &[&str]) -> ActionSpec {
    ActionSpec {
        kind: kind.to_string(),
        label: kind.to_string(),
        keys: String::new(),
        group: String::new(),
        params: params
            .iter()
            .map(|p| ParamSpec::new(p, ParamKind::Target))
            .collect(),
        targets: None,
        target_labels: None,
        blocked: None,
    }
}

impl GameModule for PokerHu {
    type State = HandState;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Heads-Up Hold'em"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: SEATS,
            max: SEATS,
            default: SEATS,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        // The hand's limits (§4.5) and its bound context (chain, rules, table, hand, roster),
        // which `Game::heat`'s bind hook writes before `configure` runs.
        for k in [
            "keyMs",
            "shuffleMs",
            "tokenMs",
            "actMs",
            "showMs",
            "callMax",
        ] {
            let v = int_opt(options, k)?;
            if v < 0 || (k == "callMax" && v < 1024) {
                return Err(format!("{k} is out of range"));
            }
        }
        let ctx = options
            .get("ctx")
            .and_then(Json::as_obj)
            .ok_or("options needs ctx")?;
        for k in ["chainId", "rulesHash"] {
            hex32(
                ctx.get(k)
                    .and_then(Json::as_str)
                    .ok_or(format!("ctx needs {k}"))?,
            )?;
        }
        for k in ["table", "hand"] {
            if ctx.get(k).and_then(Json::as_int).is_none() {
                return Err(format!("ctx needs {k}"));
            }
        }
        let roster = ctx
            .get("roster")
            .and_then(Json::as_arr)
            .ok_or("ctx needs roster")?;
        if roster.len() != SEATS {
            return Err("the roster is two seats".into());
        }
        for s in roster {
            hex32(s.as_str().ok_or("a roster key is hex")?)?;
        }
        Ok(options.clone())
    }

    fn init(&self, config: &HeatConfig, _rng: &mut Rng) -> Result<HandState, String> {
        let o = &config.options;
        let c = o.get("ctx").and_then(Json::as_obj).expect("configured");
        let str32 = |k: &str| hex32(c.get(k).and_then(Json::as_str).expect("configured"));
        let int_of = |k: &str| c.get(k).and_then(Json::as_int).expect("configured");
        let ctx = Context {
            chain_id: str32("chainId")?,
            rules_hash: str32("rulesHash")?,
            table: int_of("table") as u64,
            hand: int_of("hand") as u64,
            roster: c
                .get("roster")
                .and_then(Json::as_arr)
                .expect("configured")
                .iter()
                .map(str32_of)
                .collect::<Result<_, _>>()?,
        };
        let limits = Limits {
            key_ms: int_opt(o, "keyMs")?,
            shuffle_ms: int_opt(o, "shuffleMs")?,
            token_ms: int_opt(o, "tokenMs")?,
            act_ms: int_opt(o, "actMs")?,
            show_ms: int_opt(o, "showMs")?,
            call_max: int_opt(o, "callMax")? as usize,
        };
        let buy_in = dec(&config.buy_in)?;
        let (sb, bb) = (buy_in / 200, buy_in / 100);
        if bb == 0 {
            return Err("the buy-in cannot post a big blind".into());
        }
        let h0 = ctx.h0();
        Ok(HandState {
            button: (h0[0] & 1) as usize,
            h: h0,
            ctx,
            phase: Phase::Keys,
            pubs: [None, None],
            joint: None,
            deck: None,
            shuffled: [false; SEATS],
            tokens: BTreeMap::new(),
            revealed: BTreeMap::new(),
            bets: None,
            stacks_after_street: None,
            committed: [0; SEATS],
            mucked: [false; SEATS],
            calls: Vec::new(),
            terminal: None,
            buy_in,
            sb,
            bb,
            limits,
        })
    }

    fn phase(&self, state: &HandState) -> PhaseSpec {
        PhaseSpec {
            id: state.tag(),
            kind: if state.phase == Phase::Done {
                PhaseKind::Show
            } else {
                PhaseKind::Act
            },
            line: String::new(),
            ms: state.phase_ms(),
            sealed: false,
            round: 0,
            rounds: 1,
            multiplier: 1,
            part: None,
            grace_ms: None,
        }
    }

    fn legal(&self, state: &HandState, seat: Seat) -> Vec<ActionSpec> {
        if seat >= SEATS || state.terminal.is_some() {
            return Vec::new();
        }
        match state.phase {
            Phase::Keys if state.pubs[seat].is_none() => vec![spec("key", &["pub", "pop"])],
            Phase::Shuffle(i) if seat == i && !state.shuffled[i] => {
                vec![spec("shuffle", &["deck", "proof"])]
            }
            Phase::Holes | Phase::Board(_) | Phase::Runout | Phase::Showdown => {
                let mut out = if state.tokens_in(seat) {
                    Vec::new()
                } else {
                    vec![spec("token", &["of", "tokens", "proofs"])]
                };
                if state.phase == Phase::Showdown && !state.mucked[seat] {
                    out.push(spec("muck", &[]));
                }
                out
            }
            Phase::Street(_) => match &state.bets {
                Some(r) if r.owes(seat) => {
                    let mut out = vec![spec("fold", &[])];
                    if r.to_call(seat) == 0 {
                        out.push(spec("check", &[]));
                    } else {
                        out.push(spec("call", &[]));
                    }
                    if let Some((min, max)) = r.raise_bounds(seat) {
                        out.push(ActionSpec {
                            kind: "raise".into(),
                            label: format!("raise to {min}-{max}"),
                            ..spec("raise", &["amount"])
                        });
                    }
                    if r.stack[seat] > 0 {
                        out.push(spec("allin", &[]));
                    }
                    out
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn apply(
        &self,
        state: &HandState,
        seat: Seat,
        action: &Action,
        _ms_in: i64,
    ) -> Result<HandState, Refusal> {
        // §4.4(4): the call's canonical bytes stay under `poker_call_max`.
        let canonical = action.to_json().canonical();
        if canonical.len() > state.limits.call_max {
            return Err(bad("the call is over the call bound"));
        }
        let mut s = state.clone();
        match (s.phase, action.kind.as_str()) {
            (Phase::Keys, "key") => self.apply_key(&mut s, seat, action)?,
            (Phase::Shuffle(i), "shuffle") if seat == i => self.apply_shuffle(&mut s, action)?,
            (Phase::Holes | Phase::Board(_) | Phase::Runout | Phase::Showdown, "token") => {
                self.apply_token(&mut s, seat, action)?
            }
            (Phase::Showdown, "muck") => s.muck(seat),
            (Phase::Street(_), "fold" | "check" | "call" | "raise" | "bet" | "allin") => {
                self.apply_act(&mut s, seat, action)?
            }
            (_, "withhold") => {
                // Idle-injected only: `legal` never lists it, so no client call reaches here.
                if let Phase::Street(_) = s.phase {
                    let r = s.bets.as_mut().ok_or_else(|| bad("no round"))?;
                    r.act(seat, Play::Fold).map_err(bad)?;
                    self.fold_check(&mut s);
                } else {
                    s.forfeit(seat);
                }
            }
            _ => {
                return Err(bad(format!(
                    "{} is not accepted in {}",
                    action.kind,
                    s.tag()
                )))
            }
        }
        s.calls.push(crate::tx::call_hash(canonical.as_bytes()));
        Ok(s)
    }

    fn idle(&self, state: &HandState, seat: Seat) -> Vec<Action> {
        if state.terminal.is_some() {
            return Vec::new();
        }
        let owed = match state.phase {
            Phase::Keys => state.pubs[seat].is_none(),
            Phase::Shuffle(i) => seat == i && !state.shuffled[i],
            Phase::Holes | Phase::Board(_) | Phase::Runout => !state.tokens_in(seat),
            Phase::Showdown => !state.tokens_in(seat) && !state.mucked[seat],
            Phase::Street(_) => state.bets.as_ref().is_some_and(|r| r.owes(seat)),
            Phase::Done => false,
        };
        if !owed {
            return Vec::new();
        }
        vec![if let Phase::Street(_) = state.phase {
            Action::new("fold")
        } else {
            Action::new("withhold")
        }]
    }

    fn ready(&self, state: &HandState, seat: Seat) -> Option<bool> {
        let ready = if state.terminal.is_some() {
            true
        } else {
            match state.phase {
                Phase::Keys => state.pubs[seat].is_some(),
                Phase::Shuffle(i) => seat != i || state.shuffled[i],
                Phase::Holes | Phase::Board(_) | Phase::Runout => state.tokens_in(seat),
                Phase::Showdown => state.tokens_in(seat) || state.mucked[seat],
                Phase::Street(_) => !state.bets.as_ref().is_some_and(|r| r.owes(seat)),
                Phase::Done => true,
            }
        };
        Some(ready)
    }

    fn advance(&self, state: &HandState, _rng: &mut Rng) -> (HandState, Vec<Cue>) {
        let mut s = state.clone();
        if s.terminal.is_some() {
            s.phase = Phase::Done;
            return (s, Vec::new());
        }
        // §8's silent resolutions: anything still owed at the close resolves before the
        // transition (a seat that acted early and owes again, or `idle` already folded it).
        match s.phase {
            Phase::Street(_) => {
                if let Some(r) = s.bets.as_mut() {
                    for seat in 0..SEATS {
                        if r.owes(seat) {
                            let _ = r.act(seat, Play::Fold);
                        }
                    }
                }
                self.fold_check(&mut s);
            }
            _ => {
                for seat in 0..SEATS {
                    if self.owes_post(&s, seat) {
                        s.forfeit(seat);
                    }
                }
            }
        }
        if s.terminal.is_some() {
            s.phase = Phase::Done;
            return (s, Vec::new());
        }
        match s.phase {
            Phase::Keys => {
                if s.joint.is_none() {
                    s.abort();
                } else {
                    s.enter(Phase::Shuffle(0));
                    let h = s.h;
                    s.deck = Some(Box::new(deck::initial_deck(&h, &s.joint.expect("checked"))));
                }
            }
            Phase::Shuffle(i) => {
                if i == 0 {
                    s.enter(Phase::Shuffle(1));
                } else {
                    // Blinds commit as the Holes phase opens (§4.3).
                    s.enter(Phase::Holes);
                    s.bets = Some(Round::open(
                        [s.buy_in, s.buy_in],
                        s.button,
                        s.bb,
                        Some((s.sb, s.bb)),
                    ));
                }
            }
            Phase::Holes => {
                s.enter(Phase::Street(0));
            }
            Phase::Street(street) => {
                if let Some(r) = s.bets.take() {
                    for seat in 0..SEATS {
                        s.committed[seat] += r.bet[seat];
                    }
                    s.stacks_after_street = Some(r.stack);
                }
                let all_in = s.stacks_after_street.is_some_and(|[a, b]| a == 0 || b == 0);
                let next = if street == 3 {
                    Phase::Showdown
                } else if all_in {
                    Phase::Runout
                } else {
                    Phase::Board(street + 1)
                };
                s.enter(next);
            }
            Phase::Board(street) => {
                s.enter(Phase::Street(street));
                let stacks = s
                    .stacks_after_street
                    .take()
                    .expect("a closed street leaves stacks");
                s.bets = Some(Round::open(stacks, 1 - s.button, s.bb, None));
            }
            Phase::Runout => {
                s.enter(Phase::Showdown);
            }
            Phase::Showdown => {
                s.showdown();
            }
            Phase::Done => {}
        }
        (s, Vec::new())
    }

    fn view(&self, state: &HandState, _seat: Option<Seat>) -> Json {
        // The public table: what a spectator sees, plus nothing secret for a seat. Seats' views
        // differ only through `me` and `legal`, which `View` adds around this.
        let mut table = vec![
            ("phase", Json::from(state.tag())),
            ("h", Json::from(mine_core::hex(&state.h))),
            ("button", Json::from(state.button)),
            (
                "committed",
                Json::arr(state.committed.iter().map(|c| Json::from(c.to_string()))),
            ),
            (
                "pubs",
                Json::arr(
                    state
                        .pubs
                        .iter()
                        .map(|p| p.as_ref().map_or(Json::Null, |p| Json::from(point_hex(p)))),
                ),
            ),
            (
                "tokens",
                Json::arr(state.tokens.keys().map(|(s_, p)| {
                    Json::obj([("seat", Json::from(*s_)), ("pos", Json::Int(*p as i64))])
                })),
            ),
            (
                "revealed",
                Json::arr(state.revealed.iter().map(|(p, c)| {
                    Json::obj([
                        ("pos", Json::Int(*p as i64)),
                        ("card", Json::Int(*c as i64)),
                    ])
                })),
            ),
            ("mucked", Json::arr(state.mucked)),
            (
                "deck",
                state
                    .deck
                    .as_ref()
                    .map(|d| Json::from(hex_encode(&deck::deck_encode(d))))
                    .unwrap_or(Json::Null),
            ),
        ];
        if let Some(r) = &state.bets {
            let seat = r.to_act;
            table.push((
                "bets",
                Json::obj([
                    (
                        "bet",
                        Json::arr(r.bet.iter().map(|c| Json::from(c.to_string()))),
                    ),
                    (
                        "stack",
                        Json::arr(r.stack.iter().map(|c| Json::from(c.to_string()))),
                    ),
                    ("toAct", seat.map(Json::from).unwrap_or(Json::Null)),
                    ("minRaise", Json::from(r.min_raise.to_string())),
                ]),
            ));
        }
        if let Some(t) = &state.terminal {
            table.push((
                "terminal",
                Json::obj([
                    ("cause", Json::from(t.cause.tag())),
                    ("pot", Json::from(t.settlement.pot.to_string())),
                    (
                        "gross",
                        Json::arr(t.settlement.gross.iter().map(|c| Json::from(c.to_string()))),
                    ),
                ]),
            ));
        }
        Json::obj(table)
    }

    fn scores(&self, state: &HandState) -> Vec<i64> {
        // Informational only: the real settlement is `cash_out`. Net chips in 10^9-wei units,
        // so a MINE-scale result still fits i64.
        state
            .terminal
            .as_ref()
            .map(|t| {
                t.settlement
                    .gross
                    .iter()
                    .map(|&g| {
                        ((g as i128 - state.buy_in as i128) / 1_000_000_000)
                            .clamp(i64::MIN as i128, i64::MAX as i128)
                            as i64
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![0; SEATS])
    }

    fn done(&self, state: &HandState) -> bool {
        state.terminal.is_some()
    }

    fn cash_out(&self, state: &HandState) -> Option<CashOut> {
        let t = state.terminal.as_ref()?;
        Some(CashOut {
            pot: t.settlement.pot,
            gross: t.settlement.gross.to_vec(),
            pot_shares: t.settlement.pot_shares.to_vec(),
            weights: t.settlement.weights.to_vec(),
        })
    }

    fn state_json(&self, state: &HandState) -> Json {
        let (_, stacks) = state.chip_state();
        let mut o = vec![
            ("h", Json::from(mine_core::hex(&state.h))),
            ("phase", Json::from(state.tag())),
            ("button", Json::from(state.button)),
            ("buyIn", Json::from(state.buy_in.to_string())),
            ("sb", Json::from(state.sb.to_string())),
            ("bb", Json::from(state.bb.to_string())),
            (
                "committed",
                Json::arr(state.committed.iter().map(|c| Json::from(c.to_string()))),
            ),
            (
                "stacks",
                Json::arr(stacks.iter().map(|c| Json::from(c.to_string()))),
            ),
            (
                "pubs",
                Json::arr(
                    state
                        .pubs
                        .iter()
                        .map(|p| p.as_ref().map_or(Json::Null, |p| Json::from(point_hex(p)))),
                ),
            ),
            (
                "joint",
                state
                    .joint
                    .as_ref()
                    .map_or(Json::Null, |j| Json::from(point_hex(j))),
            ),
            (
                "deck",
                state
                    .deck
                    .as_ref()
                    .map(|d| Json::from(hex_encode(&deck::deck_encode(d))))
                    .unwrap_or(Json::Null),
            ),
            ("shuffled", Json::arr(state.shuffled)),
            ("mucked", Json::arr(state.mucked)),
            (
                "tokens",
                Json::arr(state.tokens.iter().map(|((s_, p), t)| {
                    Json::obj([
                        ("seat", Json::from(*s_)),
                        ("pos", Json::Int(*p as i64)),
                        ("token", Json::from(point_hex(t))),
                    ])
                })),
            ),
            (
                "revealed",
                Json::arr(state.revealed.iter().map(|(p, c)| {
                    Json::obj([
                        ("pos", Json::Int(*p as i64)),
                        ("card", Json::Int(*c as i64)),
                    ])
                })),
            ),
            (
                "calls",
                Json::arr(state.calls.iter().map(|c| Json::from(mine_core::hex(c)))),
            ),
        ];
        if let Some(r) = &state.bets {
            o.push((
                "bets",
                Json::obj([
                    (
                        "bet",
                        Json::arr(r.bet.iter().map(|c| Json::from(c.to_string()))),
                    ),
                    (
                        "stack",
                        Json::arr(r.stack.iter().map(|c| Json::from(c.to_string()))),
                    ),
                    ("toAct", r.to_act.map(Json::from).unwrap_or(Json::Null)),
                    ("minRaise", Json::from(r.min_raise.to_string())),
                    ("bigBlind", Json::from(r.big_blind.to_string())),
                    ("folded", Json::arr(r.folded)),
                    ("answered", Json::arr(r.answered)),
                    ("canReopen", Json::Bool(r.can_reopen)),
                ]),
            ));
        }
        o.push((
            "stacksAfterStreet",
            state.stacks_after_street.map_or(Json::Null, |s| {
                Json::arr(s.iter().map(|c| Json::from(c.to_string())))
            }),
        ));
        let l = &state.limits;
        o.push((
            "limits",
            Json::obj([
                ("keyMs", Json::Int(l.key_ms)),
                ("shuffleMs", Json::Int(l.shuffle_ms)),
                ("tokenMs", Json::Int(l.token_ms)),
                ("actMs", Json::Int(l.act_ms)),
                ("showMs", Json::Int(l.show_ms)),
                ("callMax", Json::from(l.call_max)),
            ]),
        ));
        if let Some(t) = &state.terminal {
            o.push((
                "terminal",
                Json::obj([
                    ("cause", Json::from(t.cause.tag())),
                    ("pot", Json::from(t.settlement.pot.to_string())),
                    (
                        "weights",
                        Json::arr(
                            t.settlement
                                .weights
                                .iter()
                                .map(|c| Json::from(c.to_string())),
                        ),
                    ),
                    (
                        "potShares",
                        Json::arr(
                            t.settlement
                                .pot_shares
                                .iter()
                                .map(|c| Json::from(c.to_string())),
                        ),
                    ),
                    (
                        "gross",
                        Json::arr(t.settlement.gross.iter().map(|c| Json::from(c.to_string()))),
                    ),
                ]),
            ));
        }
        let ctx = &state.ctx;
        o.push((
            "ctx",
            Json::obj([
                ("chainId", Json::from(mine_core::hex(&ctx.chain_id))),
                ("rulesHash", Json::from(mine_core::hex(&ctx.rules_hash))),
                ("table", Json::Int(ctx.table as i64)),
                ("hand", Json::Int(ctx.hand as i64)),
                (
                    "roster",
                    Json::arr(ctx.roster.iter().map(|k| Json::from(mine_core::hex(k)))),
                ),
            ]),
        ));
        Json::obj(o)
    }
}

fn str32_of(s: &Json) -> Result<Hash, String> {
    hex32(s.as_str().ok_or("a roster key is hex")?)
}

impl PokerHu {
    /// A seat still owes a required post for the phase.
    fn owes_post(&self, s: &HandState, seat: usize) -> bool {
        match s.phase {
            Phase::Keys => s.pubs[seat].is_none(),
            Phase::Shuffle(i) => seat == i && !s.shuffled[i],
            Phase::Holes | Phase::Board(_) | Phase::Runout => !s.tokens_in(seat),
            Phase::Showdown => !s.tokens_in(seat) && !s.mucked[seat],
            _ => false,
        }
    }

    /// §4.4 for `key`: canonical point and pop bytes, PoP under `h0`, one share per seat, and a
    /// non-infinity joint key when both shares are present.
    fn apply_key(&self, s: &mut HandState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        let Some(slot) = s.pubs.get(seat) else {
            return Err(bad("invalid seat"));
        };
        if slot.is_some() {
            return Err(bad("the share is already posted"));
        }
        let pub_ = group::point_decode(
            &unhex(a.str("pub").ok_or_else(|| bad("needs pub"))?).map_err(bad)?,
        )
        .map_err(bad)?;
        let pop =
            key::pop_decode(&unhex(a.str("pop").ok_or_else(|| bad("needs pop"))?).map_err(bad)?)
                .map_err(bad)?;
        key::verify_pop(&s.ctx.h0(), seat as u8, &pub_, &pop).map_err(bad)?;
        let joint = match seat {
            0 => s.pubs[1].map(|y1| group::add(&pub_, &y1)),
            1 => s.pubs[0].map(|y0| group::add(&y0, &pub_)),
            _ => return Err(bad("invalid seat")),
        };
        if let Some(ref j) = joint {
            if group::is_zero(j) {
                return Err(bad("the joint key cannot be the point at infinity"));
            }
        }
        s.pubs[seat] = Some(pub_);
        if joint.is_some() {
            s.joint = joint;
        }
        Ok(())
    }

    /// §4.4 for `shuffle`: the call comes from the designated seat, the deck is 52 canonical
    /// ciphertexts, and the proof verifies over the bound `h_k`.
    fn apply_shuffle(&self, s: &mut HandState, a: &Action) -> Result<(), Refusal> {
        let Phase::Shuffle(i) = s.phase else {
            return Err(bad("not in a shuffle phase"));
        };
        match s.shuffled.get(i) {
            Some(true) => return Err(bad("the shuffle is already posted")),
            Some(false) => {}
            None => return Err(bad("shuffle seat out of bounds")),
        }
        let bytes = unhex(a.str("deck").ok_or_else(|| bad("needs deck"))?).map_err(bad)?;
        let out = deck::deck_decode(&bytes).map_err(bad)?;
        let proof = unhex(a.str("proof").ok_or_else(|| bad("needs proof"))?).map_err(bad)?;
        let (h, joint, inn) = (
            s.h,
            s.joint.ok_or_else(|| bad("no joint key"))?,
            s.deck.as_deref().copied().ok_or_else(|| bad("no deck"))?,
        );
        shuffle::verify_shuffle(&h, &inn, &out, &proof, &joint).map_err(bad)?;
        let Some(slot) = s.shuffled.get_mut(i) else {
            return Err(bad("shuffle seat out of bounds"));
        };
        *slot = true;
        s.deck = Some(Box::new(out));
        Ok(())
    }

    /// §4.4 for `token`: one call covers exactly the seat's required positions (the pending
    /// bound of §4.4(5)); each token is a canonical point with a DLEQ that verifies under
    /// `h_k`; a position's second token decodes the card into the public `revealed` map.
    fn apply_token(&self, s: &mut HandState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        let mut of: Vec<u8> = a
            .str("of")
            .ok_or_else(|| bad("needs of"))?
            .split(',')
            .map(|p| p.parse::<u8>())
            .collect::<Result<_, _>>()
            .map_err(|_| bad("bad of"))?;
        let mut want: Vec<u8> = s
            .required(seat)
            .into_iter()
            .filter(|p| !s.tokens.contains_key(&(seat, *p)))
            .collect();
        of.sort_unstable();
        want.sort_unstable();
        if of != want {
            return Err(bad(format!(
                "of {of:?} is not exactly this seat's required posts {want:?}"
            )));
        }
        let tokens_b = unhex(a.str("tokens").ok_or_else(|| bad("needs tokens"))?).map_err(bad)?;
        let proofs_b = unhex(a.str("proofs").ok_or_else(|| bad("needs proofs"))?).map_err(bad)?;
        if tokens_b.len() != of.len() * group::POINT_BYTES
            || proofs_b.len() != of.len() * reveal::DLEQ_BYTES
        {
            return Err(bad("tokens/proofs do not match of"));
        }
        let pub_ = s.pubs[seat].ok_or_else(|| bad("no key share"))?;
        let deck_ = *s.deck.as_deref().ok_or_else(|| bad("no deck"))?;
        for (i, &pos) in of.iter().enumerate() {
            let t = group::point_decode(
                &tokens_b[i * group::POINT_BYTES..(i + 1) * group::POINT_BYTES],
            )
            .map_err(bad)?;
            let d = reveal::dleq_decode(
                &proofs_b[i * reveal::DLEQ_BYTES..(i + 1) * reveal::DLEQ_BYTES],
            )
            .map_err(bad)?;
            reveal::verify_dleq(&s.h, seat as u8, pos, &pub_, &deck_[pos as usize].u, &t, &d)
                .map_err(bad)?;
            s.tokens.insert((seat, pos), t);
            if let (Some(t0), Some(t1)) = (s.tokens.get(&(0, pos)), s.tokens.get(&(1, pos))) {
                if let std::collections::btree_map::Entry::Vacant(e) = s.revealed.entry(pos) {
                    let m = group::sub(&deck_[pos as usize].v, &group::add(t0, t1));
                    let card =
                        deck::card_index(&m).ok_or_else(|| bad("the decoded point is no card"))?;
                    e.insert(card);
                }
            }
        }
        // The seat that still owed can no longer be conceded by its own muck, but a seat whose
        // tokens just landed while the other had mucked wins the hand now.
        if s.phase == Phase::Showdown && s.mucked[1 - seat] && s.tokens_in(seat) {
            s.win_terminal(seat, Cause::Fold);
        }
        Ok(())
    }

    /// A betting action: `bet`/`raise` carry `amount` as a decimal of chips (the raise-to).
    fn apply_act(&self, s: &mut HandState, seat: Seat, a: &Action) -> Result<(), Refusal> {
        let play = match a.kind.as_str() {
            "fold" => Play::Fold,
            "check" => Play::Check,
            "call" => Play::Call,
            "allin" => Play::AllIn,
            "bet" | "raise" => {
                let amount =
                    dec(a.str("amount").ok_or_else(|| bad("needs amount"))?).map_err(bad)?;
                Play::To(amount)
            }
            _ => return Err(bad("bad act")),
        };
        let r = s.bets.as_mut().ok_or_else(|| bad("no round"))?;
        r.act(seat, play).map_err(bad)?;
        self.fold_check(&mut *s);
        Ok(())
    }

    /// A fold anywhere resolves the hand now: the pot to the other seat.
    fn fold_check(&self, s: &mut HandState) {
        let Some(r) = &s.bets else { return };
        if let Some(loser) = r.folded.iter().position(|&f| f) {
            let winner = 1 - loser;
            let (committed, stack) = s.chip_state();
            s.fold_terminal(winner, committed, stack);
        }
    }
}

impl HandState {
    /// A seat that withheld a required post forfeits the hand like a fold (§8): committed chips
    /// to the pot, the pot to the other seat, uncommitted chips back. Two withholds/mucks at
    /// once are a dead hand.
    pub(crate) fn forfeit(&mut self, seat: usize) {
        if self.terminal.is_some() {
            return;
        }
        match self.phase {
            // Pre-boundary: a missing key or shuffle aborts the hand for everyone.
            Phase::Keys | Phase::Shuffle(_) => self.abort(),
            Phase::Showdown => self.muck(seat),
            Phase::Holes | Phase::Board(_) | Phase::Runout => {
                if self.tokens_in(1 - seat) {
                    self.win_terminal(1 - seat, Cause::Fold);
                } else {
                    self.dead();
                }
            }
            _ => {}
        }
    }

    /// A muck or withhold at showdown: the seat concedes. If the other seat conceded too the
    /// hand is dead; if it has posted its required tokens it takes the pot now.
    pub(crate) fn muck(&mut self, seat: usize) {
        if self.terminal.is_some() {
            return;
        }
        self.mucked[seat] = true;
        if self.mucked[1 - seat] {
            self.dead();
        } else if self.tokens_in(1 - seat) {
            self.win_terminal(1 - seat, Cause::Fold);
        }
    }

    /// The pre-boundary abort (§8): `SettlePot{pot:0}` — every buy-in returns in full.
    fn abort(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        self.terminal = Some(Terminal {
            cause: Cause::Abort,
            settlement: Settlement {
                pot: 0,
                weights: [0; SEATS],
                pot_shares: [0; SEATS],
                gross: [self.buy_in; SEATS],
            },
        });
        self.phase = Phase::Done;
    }

    /// A dead hand (§8): `pot:0`, each seat's own committed chips return, no rake.
    fn dead(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let (committed, stack) = self.chip_state();
        self.terminal = Some(Terminal {
            cause: Cause::DeadHand,
            settlement: Settlement {
                pot: 0,
                weights: [0; SEATS],
                pot_shares: [0; SEATS],
                gross: [stack[0] + committed[0], stack[1] + committed[1]],
            },
        });
        self.phase = Phase::Done;
    }

    /// The forfeit's cousin of a fold: the winner takes the committed pot, its own matched
    /// contribution included; unmatched chips return to their seat.
    fn win_terminal(&mut self, winner: usize, cause: Cause) {
        if self.terminal.is_some() {
            return;
        }
        let (committed, stack) = self.chip_state();
        let mut rank = [None; SEATS];
        rank[winner] = Some(0);
        self.terminal = Some(Terminal {
            cause,
            settlement: crate::rules::settle(
                committed,
                stack,
                [true; SEATS],
                rank,
                1 - self.button,
            ),
        });
        self.phase = Phase::Done;
    }

    /// Fold: the non-folder wins.
    fn fold_terminal(&mut self, winner: usize, committed: [Chips; SEATS], stack: [Chips; SEATS]) {
        if self.terminal.is_some() {
            return;
        }
        let mut rank = [None; SEATS];
        rank[winner] = Some(0);
        let mut alive = [true; SEATS];
        alive[1 - winner] = false;
        self.terminal = Some(Terminal {
            cause: Cause::Fold,
            settlement: crate::rules::settle(committed, stack, alive, rank, 1 - self.button),
        });
        self.phase = Phase::Done;
    }

    /// Showdown: compare the live seats' best five of seven.
    fn showdown(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let (committed, stack) = self.chip_state();
        let board: Vec<u8> = (4..=8u8)
            .filter_map(|p| self.revealed.get(&p).copied())
            .collect();
        let mut rank = [None; SEATS];
        for (seat, slot) in rank.iter_mut().enumerate() {
            if self.mucked[seat] {
                continue;
            }
            let holes: Vec<u8> = [seat as u8, seat as u8 + 2]
                .iter()
                .filter_map(|p| self.revealed.get(p).copied())
                .collect();
            if holes.len() == 2 && board.len() == 5 {
                let mut cards = [0u8; 7];
                cards[..2].copy_from_slice(&holes);
                cards[2..].copy_from_slice(&board);
                *slot = Some(crate::rules::eval7(cards));
            }
        }
        self.terminal = Some(Terminal {
            cause: Cause::Showdown,
            settlement: crate::rules::settle(
                committed,
                stack,
                [true; SEATS],
                rank,
                1 - self.button,
            ),
        });
        self.phase = Phase::Done;
    }

    /// Committed-so-far and uncommitted stacks, from the live round or the stashed ones.
    pub(crate) fn chip_state(&self) -> ([Chips; SEATS], [Chips; SEATS]) {
        match (&self.bets, self.stacks_after_street) {
            (Some(r), _) => (
                [self.committed[0] + r.bet[0], self.committed[1] + r.bet[1]],
                r.stack,
            ),
            (None, Some(stacks)) => (self.committed, stacks),
            (None, None) => (
                self.committed,
                [
                    self.buy_in - self.committed[0],
                    self.buy_in - self.committed[1],
                ],
            ),
        }
    }
}
