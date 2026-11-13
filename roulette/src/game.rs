//! Social Roulette as a GameModule: a score race of six spins on nine spots. Every seat gets the
//! same five chips each spin, one action puts one chip down, bets are open, and a shared spot
//! splits its win by stake.
//!
//! A spin is three phases. `bet` takes chips. Its end draws the pocket, and `spin` plays the
//! wheel while the view still hides the result. `pay` shows it and adds the scores.
use crate::board::{covers, pocket_name, pocket_tone, SpotKind, POCKETS, SPOTS};
use crate::rules::{blocked, configure, ints, place, settle, FeltRow, RouletteOptions, SpinResult};
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Bet,
    Spin,
    Pay,
    Done,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Bet => "bet",
            Stage::Spin => "spin",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "bet" => Stage::Bet,
            "spin" => Stage::Spin,
            "pay" => Stage::Pay,
            "done" => Stage::Done,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouletteState {
    pub o: RouletteOptions,
    pub seats: usize,
    pub round: i64,
    pub stage: Stage,
    /// Chips each seat still holds in this spin.
    pub hands: Vec<i64>,
    pub felt: Vec<FeltRow>,
    /// Where each seat's automatic bet goes: its most recent spot, or an even-money spot drawn at the start.
    pub last_spot: Vec<String>,
    pub scores: Vec<i64>,
    /// The current spin's result, from the close of betting until the next close.
    pub spin: Option<SpinResult>,
    pub pockets: Vec<i64>,
}

pub const PITCH: &str = "Tap a spot to bet a chip. Share a spot and you split its win.";

/// When the ball lands, in ms into the spin phase. The rest of the phase holds the result.
pub fn land_ms(o: &RouletteOptions) -> i64 {
    (o.spin_ms - 700).max(0)
}

/// The cues of a bet phase: the deal, a multiplier that just rose, the last spin.
fn bet_cues(o: &RouletteOptions, round: i64) -> Vec<Cue> {
    let mut cues = vec![Cue::new("deal", 0, 300).amount(o.allowance)];
    let m = o.mult[round as usize];
    let mut at = 0;
    if round > 0 && m != o.mult[round as usize - 1] {
        let text = match m {
            2 => "DOUBLE POINTS".to_string(),
            3 => "TRIPLE POINTS".to_string(),
            _ => format!("POINTS x{m}"),
        };
        cues.push(Cue::new("callout", at, 900).amount(m).text(text));
        at += 900;
    }
    if round == o.spins - 1 && o.spins > 1 {
        cues.push(Cue::new("callout", at, 900).text("LAST SPIN"));
    }
    cues
}

/// The cues of the heat's first bet phase. The engine has nowhere to take them from (`init`
/// returns only a state), so whoever shows the table plays these with the first phase.
pub fn opening_cues(options: &Json) -> Result<Vec<Cue>, String> {
    Ok(bet_cues(&configure(options)?, 0))
}

fn close_bets(s: &RouletteState, rng: &mut Rng) -> (RouletteState, Vec<Cue>) {
    let pocket = rng.int(POCKETS) as i64;
    let spin = settle(&s.o, &s.felt, pocket, s.seats, s.round);
    let land = land_ms(&s.o);
    let mut cues = vec![Cue::new("close", 0, 400).text("NO MORE BETS")];
    for row in s.felt.iter().filter(|r| r.auto) {
        cues.push(
            Cue::new("place", 0, 300)
                .seat(row.seat)
                .target(&row.spot)
                .amount(row.amount)
                .text("auto"),
        );
    }
    cues.push(Cue::new("spin", 0, land).amount(pocket));
    let won: Vec<&str> = SPOTS
        .iter()
        .filter(|sp| covers(sp.id, pocket))
        .map(|sp| sp.id)
        .collect();
    let data = Json::obj([
        ("tone", Json::from(pocket_tone(pocket))),
        ("spots", Json::arr(won.iter().copied())),
    ]);
    cues.push(
        Cue::new("draw", land, s.o.spin_ms - land)
            .amount(pocket)
            .text(pocket_name(pocket))
            .data(data),
    );
    let mut pockets = s.pockets.clone();
    pockets.push(pocket);
    // Chips not bet by the close are gone.
    (
        RouletteState {
            stage: Stage::Spin,
            spin: Some(spin),
            hands: vec![0; s.hands.len()],
            pockets,
            ..s.clone()
        },
        cues,
    )
}

fn pay(s: &RouletteState) -> (RouletteState, Vec<Cue>) {
    let gains = s
        .spin
        .as_ref()
        .map_or_else(Vec::new, |spin| spin.gains.clone());
    let scores: Vec<i64> = s
        .scores
        .iter()
        .enumerate()
        .map(|(seat, score)| score + gains.get(seat).copied().unwrap_or(0))
        .collect();
    let mut cues = Vec::new();
    // A seat's result, said once: what it won, or that it won nothing. The table shows the
    // viewer's own as a banner.
    for (seat, &gain) in gains.iter().enumerate() {
        if gain > 0 {
            cues.push(Cue::new("win", 0, 1200).seat(seat).amount(gain));
            cues.push(
                Cue::new("score", 150 + seat as i64 * 60, 700)
                    .seat(seat)
                    .amount(gain),
            );
        } else {
            cues.push(Cue::new("lose", 0, 900).seat(seat));
        }
    }
    let mut order: Vec<Seat> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then(a.cmp(&b)));
    cues.push(
        Cue::new("rank", s.o.pay_ms.min(900), 500).data(Json::obj([("order", Json::arr(order))])),
    );
    (
        RouletteState {
            stage: Stage::Pay,
            scores,
            ..s.clone()
        },
        cues,
    )
}

fn next_spin(s: &RouletteState) -> (RouletteState, Vec<Cue>) {
    let round = s.round + 1;
    if round >= s.o.spins {
        return (
            RouletteState {
                stage: Stage::Done,
                felt: Vec::new(),
                ..s.clone()
            },
            Vec::new(),
        );
    }
    let state = RouletteState {
        round,
        stage: Stage::Bet,
        felt: Vec::new(),
        hands: vec![s.o.allowance; s.hands.len()],
        ..s.clone()
    };
    (state, bet_cues(&s.o, round))
}

/// The state as `state_json` writes it, read back: a light client runs the game's own `view` on
/// the state the leaf commits to, and compares what it is shown with that.
pub fn state_from_json(j: &Json) -> Option<RouletteState> {
    let o = configure(j.get("o")?).ok()?;
    let spin = match j.get("spin")? {
        Json::Null => None,
        s => Some(SpinResult::from_json(s)?),
    };
    let state = RouletteState {
        seats: usize::try_from(j.get("seats")?.as_int()?).ok()?,
        round: j.get("round")?.as_int()?,
        stage: Stage::parse(j.get("stage")?.as_str()?)?,
        hands: ints(j.get("hands")?)?,
        felt: j
            .get("felt")?
            .as_arr()?
            .iter()
            .map(FeltRow::from_json)
            .collect::<Option<Vec<_>>>()?,
        last_spot: j
            .get("lastSpot")?
            .as_arr()?
            .iter()
            .map(|s| s.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()?,
        scores: ints(j.get("scores")?)?,
        spin,
        pockets: ints(j.get("pockets")?)?,
        o,
    };
    // Read back, it must write the same: nothing was dropped or invented.
    (Roulette.state_json(&state) == *j).then_some(state)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Roulette;

impl GameModule for Roulette {
    type State = RouletteState;

    fn id(&self) -> &'static str {
        "roulette"
    }

    fn name(&self) -> &'static str {
        "Social Roulette"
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

    fn init(&self, config: &HeatConfig, rng: &mut Rng) -> Result<RouletteState, String> {
        let o = configure(&config.options)?;
        let even: Vec<&str> = SPOTS
            .iter()
            .filter(|s| s.kind == SpotKind::Even)
            .map(|s| s.id)
            .collect();
        Ok(RouletteState {
            seats: config.seats,
            round: 0,
            stage: Stage::Bet,
            hands: vec![o.allowance; config.seats],
            felt: Vec::new(),
            last_spot: (0..config.seats)
                .map(|_| even[rng.int(even.len() as u64) as usize].to_string())
                .collect(),
            scores: vec![0; config.seats],
            spin: None,
            pockets: Vec::new(),
            o,
        })
    }

    fn phase(&self, s: &RouletteState) -> PhaseSpec {
        let (id, kind, line, ms) = match s.stage {
            Stage::Bet => (
                "bet",
                PhaseKind::Act,
                "PLACE YOUR CHIPS".to_string(),
                s.o.bet_ms,
            ),
            Stage::Spin => (
                "spin",
                PhaseKind::Show,
                "NO MORE BETS".to_string(),
                s.o.spin_ms,
            ),
            _ => (
                "pay",
                PhaseKind::Show,
                s.spin
                    .as_ref()
                    .map_or("HEAT OVER".to_string(), |spin| pocket_name(spin.pocket)),
                s.o.pay_ms,
            ),
        };
        PhaseSpec {
            id: id.into(),
            kind,
            line,
            ms,
            sealed: false,
            round: s.round as u32,
            rounds: s.o.spins as u32,
            multiplier: s.o.mult.get(s.round as usize).copied().unwrap_or(1),
            part: None,
            grace_ms: None,
        }
    }

    // One action for each spot a chip can still go on, with a key of its own. A full spot and an
    // empty hand are left out, not greyed out.
    fn legal(&self, s: &RouletteState, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Bet {
            return Vec::new();
        }
        let hand = s.hands.get(seat).copied().unwrap_or(0);
        SPOTS
            .iter()
            .filter(|sp| blocked(&s.o, &s.felt, hand, seat, sp.id).is_none())
            .map(|sp| ActionSpec {
                kind: sp.id.into(),
                label: format!("Chip on {}", sp.label),
                keys: sp.key.into(),
                group: "Bet".into(),
                params: Vec::new(),
                targets: Some(vec![sp.id.to_string()]),
                target_labels: None,
                blocked: None,
            })
            .collect()
    }

    fn apply(
        &self,
        s: &RouletteState,
        seat: Seat,
        action: &Action,
        ms_in: i64,
    ) -> Result<RouletteState, Refusal> {
        if s.stage != Stage::Bet {
            return Err(Refusal::new("bets are closed"));
        }
        let spot = action.kind.as_str();
        let Some(&hand) = s.hands.get(seat) else {
            return Err(Refusal::new("no such seat"));
        };
        // The engine plays an idle seat's move at exactly the phase's length, a time no seat can send.
        let placed = place(&s.o, &s.felt, hand, seat, spot, ms_in >= s.o.bet_ms)?;
        let mut next = s.clone();
        next.felt = placed.felt;
        next.hands[seat] = placed.hand;
        next.last_spot[seat] = spot.to_string();
        Ok(next)
    }

    fn idle(&self, s: &RouletteState, seat: Seat) -> Vec<Action> {
        match (s.stage, s.last_spot.get(seat)) {
            (Stage::Bet, Some(spot)) => vec![Action::new(spot)],
            _ => Vec::new(),
        }
    }

    // Chips cannot be moved, so a seat with nowhere left to put one has nothing more to say.
    fn ready(&self, s: &RouletteState, seat: Seat) -> Option<bool> {
        Some(s.stage == Stage::Bet && self.legal(s, seat).is_empty())
    }

    fn advance(&self, s: &RouletteState, rng: &mut Rng) -> (RouletteState, Vec<Cue>) {
        match s.stage {
            Stage::Bet => close_bets(s, rng),
            Stage::Spin => pay(s),
            Stage::Pay => next_spin(s),
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &RouletteState, seat: Option<Seat>) -> Json {
        let turning = s.stage == Stage::Spin;
        let pockets = if turning {
            &s.pockets[..s.pockets.len().saturating_sub(1)]
        } else {
            &s.pockets[..]
        };
        Json::obj([
            ("round", Json::Int(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            ("chip", Json::Int(s.o.chip)),
            ("cap", Json::Int(s.o.cap)),
            ("allowance", Json::Int(s.o.allowance)),
            ("mult", Json::arr(s.o.mult.iter().copied())),
            ("share", Json::from(s.o.share.as_str())),
            (
                "spots",
                Json::Arr(SPOTS.iter().map(|sp| sp.to_json()).collect()),
            ),
            (
                "hand",
                Json::Int(
                    seat.and_then(|seat| s.hands.get(seat).copied())
                        .unwrap_or(0),
                ),
            ),
            ("hands", Json::arr(s.hands.iter().copied())),
            (
                "felt",
                Json::Arr(s.felt.iter().map(FeltRow::to_json).collect()),
            ),
            (
                "last",
                if turning {
                    Json::Null
                } else {
                    s.spin.as_ref().map_or(Json::Null, SpinResult::to_json)
                },
            ),
            ("pockets", Json::arr(pockets.iter().copied())),
        ])
    }

    fn scores(&self, s: &RouletteState) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &RouletteState) -> bool {
        s.stage == Stage::Done
    }

    fn state_json(&self, s: &RouletteState) -> Json {
        Json::obj([
            ("o", s.o.to_json()),
            ("seats", Json::from(s.seats)),
            ("round", Json::Int(s.round)),
            ("stage", Json::from(s.stage.as_str())),
            ("hands", Json::arr(s.hands.iter().copied())),
            (
                "felt",
                Json::Arr(s.felt.iter().map(FeltRow::to_json).collect()),
            ),
            ("lastSpot", Json::arr(s.last_spot.iter())),
            ("scores", Json::arr(s.scores.iter().copied())),
            (
                "spin",
                s.spin.as_ref().map_or(Json::Null, SpinResult::to_json),
            ),
            ("pockets", Json::arr(s.pockets.iter().copied())),
        ])
    }
}
