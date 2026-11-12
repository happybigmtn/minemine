//! Social Roulette as a GameModule. A spin is three phases: `bet` takes bets, its end draws the
//! pocket and `spin` plays the wheel while the view still hides the result, `pay` shows it and
//! adds the scores.
use crate::board::{covers, pocket_label, pocket_name, pocket_tone, SpotKind, POCKETS, SPOTS};
use crate::rules::{configure, place, settle, FeltRow, RouletteOptions, SpinResult};
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, ParamKind, ParamSpec, PhaseKind,
    PhaseSpec, Refusal, Rng, Seat, SeatRange,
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

pub const PITCH: &str = "Share a spot, split the win.";

/// When the ball lands, in ms into the spin phase. The rest of the phase holds the result.
pub fn land_ms(o: &RouletteOptions) -> i64 {
    (o.spin_ms - 700).max(0)
}

// Basis points as a percentage the way JavaScript prints `bps / 100`.
fn percent(bps: i64) -> String {
    match (bps / 100, bps % 100) {
        (whole, 0) => whole.to_string(),
        (whole, frac) if frac % 10 == 0 => format!("{whole}.{}", frac / 10),
        (whole, frac) => format!("{whole}.{frac:02}"),
    }
}

/// The cues of a bet phase: the deal, a multiplier that just rose, the last spin, the tax window.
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
    if o.tax_ms > 0 && o.tax_bps > 0 {
        cues.push(
            Cue::new("tax", o.bet_ms - o.tax_ms, o.tax_ms)
                .amount(o.tax_bps)
                .text(format!(
                    "LATE: JOINING A SPOT COSTS {}%",
                    percent(o.tax_bps)
                )),
        );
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
            .target(format!("n{}", pocket_label(pocket)))
            .amount(pocket)
            .text(pocket_name(pocket))
            .data(data),
    );
    for sp in SPOTS
        .iter()
        .filter(|sp| s.felt.iter().any(|r| r.spot == sp.id))
    {
        cues.push(
            Cue::new(
                if won.contains(&sp.id) { "win" } else { "lose" },
                land + 100,
                600,
            )
            .target(sp.id),
        );
    }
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
    let Some(spin) = &s.spin else {
        return (
            RouletteState {
                stage: Stage::Pay,
                ..s.clone()
            },
            Vec::new(),
        );
    };
    let scores: Vec<i64> = s
        .scores
        .iter()
        .zip(&spin.gains)
        .map(|(score, gain)| score + gain)
        .collect();
    let mut cues = Vec::new();
    let mut split: Vec<&str> = Vec::new();
    for row in &spin.rows {
        if row.back == 0 || row.sharers < 2 || split.contains(&row.spot.as_str()) {
            continue;
        }
        split.push(&row.spot);
        cues.push(
            Cue::new("split", 0, 900)
                .target(&row.spot)
                .amount(row.sharers as i64)
                .text(format!("SPLIT {}", row.sharers)),
        );
    }
    for (seat, &gain) in spin.gains.iter().enumerate() {
        cues.push(if gain > 0 {
            Cue::new("score", 150 + seat as i64 * 60, 700)
                .seat(seat)
                .amount(gain)
        } else {
            Cue::new("lose", 150, 400).seat(seat)
        });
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

fn spent(s: &RouletteState, seat: Seat, spot: &str) -> i64 {
    s.felt
        .iter()
        .find(|r| r.seat == seat && r.spot == spot)
        .map_or(0, |r| r.spent)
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
            Stage::Bet => ("bet", PhaseKind::Act, "PLACE BETS".to_string(), s.o.bet_ms),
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
        }
    }

    fn legal(&self, s: &RouletteState, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Bet {
            return Vec::new();
        }
        let hand = s.hands.get(seat).copied().unwrap_or(0);
        let open: Vec<String> = SPOTS
            .iter()
            .filter(|sp| spent(s, seat, sp.id) < s.o.cap)
            .map(|sp| sp.id.to_string())
            .collect();
        let blocked = (hand <= 0).then(|| "your hand is empty".to_string());
        let target = ParamSpec::new("target", ParamKind::Target);
        let amount = ParamSpec {
            min: Some(s.o.chip),
            max: Some(s.o.chip.max(hand.min(s.o.cap))),
            ..ParamSpec::new("amount", ParamKind::Amount)
        };
        let spec = |kind: &str, label: &str, keys: &str, params: Vec<ParamSpec>| ActionSpec {
            kind: kind.into(),
            label: label.into(),
            keys: keys.into(),
            group: "Bet".into(),
            params,
            targets: Some(open.clone()),
            target_labels: None,
            blocked: blocked.clone(),
        };
        vec![
            spec(
                "bet",
                "Bet chips on a spot",
                "b",
                vec![target.clone(), amount],
            ),
            spec("max", "Fill a spot", "m", vec![target]),
        ]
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
        if action.kind != "bet" && action.kind != "max" {
            return Err(Refusal::new("unknown action"));
        }
        let Some(spot) = action.str("target") else {
            return Err(Refusal::new("no such spot"));
        };
        let Some(&hand) = s.hands.get(seat) else {
            return Err(Refusal::new("no such seat"));
        };
        let amount = if action.kind == "max" {
            let amount = hand.min(s.o.cap - spent(s, seat, spot));
            if amount <= 0 {
                return Err(Refusal::new(if hand <= 0 {
                    "not enough chips".to_string()
                } else {
                    format!("max {} on a spot", s.o.cap)
                }));
            }
            amount
        } else {
            match action.int("amount") {
                Some(amount) => amount,
                None => {
                    return Err(Refusal::new(format!(
                        "bets are whole chips of {}",
                        s.o.chip
                    )))
                }
            }
        };
        // The engine plays an idle seat's move at exactly the phase's length, a time no seat can send.
        let auto = ms_in >= s.o.bet_ms;
        let late = !auto && ms_in >= s.o.bet_ms - s.o.tax_ms;
        let placed = place(&s.o, &s.felt, hand, seat, spot, amount, late, auto)?;
        let mut next = s.clone();
        next.felt = placed.felt;
        next.hands[seat] = placed.hand;
        next.last_spot[seat] = spot.to_string();
        Ok(next)
    }

    fn idle(&self, s: &RouletteState, seat: Seat) -> Vec<Action> {
        match (s.stage, s.last_spot.get(seat)) {
            (Stage::Bet, Some(spot)) => vec![Action::new("bet")
                .with_str("target", spot)
                .with_int("amount", s.o.chip)],
            _ => Vec::new(),
        }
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
            ("taxFromMs", Json::Int(s.o.bet_ms - s.o.tax_ms)),
            (
                "taxBps",
                Json::Int(if s.o.tax_ms > 0 { s.o.tax_bps } else { 0 }),
            ),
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
