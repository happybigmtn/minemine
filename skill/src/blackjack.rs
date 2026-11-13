//! Blackjack on the owner's rules (GDD decision 135; `app/games/blackjack/src`), on the shared
//! kit. Six hands in three parts, the last two hands' pot tripled. A hand: every seat is dealt two
//! cards face up and the dealer shows one. Then decision rounds: every seat still in seals Hit or
//! Stand (and, in the hand's first round only, Back the dealer), all opened together; each hit's
//! card is drawn after the seal. Over 21 is out; a seat on 21, a two-card 21 and a seat that has
//! hit `cap` times stand. Then the dealer draws to 17. Of the seats that beat the dealer the best
//! hand takes the whole pot, shared by seats level on it (a two-card 21 beats any other 21). If
//! none beats the dealer its backers share the pot, unless a playing seat is level with the
//! dealer: a push. A pot nobody takes rolls on. A tie for a paid place is played off in one hand.
//!
//! **Every draw has its own seed on the chain.** The TypeScript numbers a phase's round by the
//! hand, and its engine draws a whole hand from one seed. A seed is public once the chain delivers
//! it, so here each moment that draws is a round of its own ([`opening`]): the deal, and each
//! decision round, whose hits and (after the last) the dealer's cards are drawn from a seed fixed
//! only after that round's seals have opened. `gen/skill.ts` numbers the TypeScript's phases the
//! same way, and nothing else differs.
use crate::kit::{
    kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_round, kit_settle_tie, kit_tie,
    kit_view, pot_weight, rounds_of, shape_of, tied_for_paid, Keys, Kit, SPARK_CAP,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-blackjack";
pub const PITCH: &str =
    "Hit as often as you like. The best hand over the dealer takes the pot. Or back the dealer";
/// How many rounds of the engine one hand spans: the deal, and at most nine decision rounds.
pub const SPAN: u32 = 16;

pub type Card = i64;

/// An ace counts 1 here; [`total`] lifts one ace to 11 when that does not bust.
pub fn pips(card: Card) -> i64 {
    (card % 13 + 1).min(10)
}

/// A hand's total, and whether an ace is counting 11.
pub fn total(cards: &[Card]) -> (i64, bool) {
    let sum: i64 = cards.iter().map(|&c| pips(c)).sum();
    let ace = cards.iter().any(|&c| pips(c) == 1);
    if ace && sum + 10 <= 21 {
        (sum + 10, true)
    } else {
        (sum, false)
    }
}

pub fn is_natural(cards: &[Card]) -> bool {
    cards.len() == 2 && total(cards).0 == 21
}

/// How a hand ranks, in halves: twice its total, a two-card 21 one above any other 21, a bust 0.
pub fn rank2(cards: &[Card]) -> i64 {
    let t = total(cards).0;
    if t > 21 || cards.is_empty() {
        0
    } else {
        2 * t + i64::from(is_natural(cards))
    }
}

fn draw(rng: &mut Rng) -> Card {
    rng.int(52) as i64
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub hands: i64,
    pub finish: i64,
    pub ante: i64,
    /// The most hits a seat may take in a hand.
    pub cap: i64,
    /// 1: a hand level with the dealer is a push, which stops the dealer's backers.
    pub push: i64,
    pub deal_ms: i64,
    pub decide_ms: i64,
    pub again_ms: i64,
    pub reveal_ms: i64,
    pub dealer_ms: i64,
    pub pay_ms: i64,
}

const OPTION_KEYS: [&str; 11] = [
    "hands", "finish", "ante", "cap", "push", "dealMs", "decideMs", "againMs", "revealMs",
    "dealerMs", "payMs",
];

pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(o, &OPTION_KEYS)?;
    Ok(Options {
        hands: read::option(o, "hands", 3, 10, 6)?,
        finish: read::option(o, "finish", 1, 5, 3)?,
        ante: read::option(o, "ante", 1, 1_000_000, 100)?,
        cap: read::option(o, "cap", 1, 9, 5)?,
        push: read::option(o, "push", 0, 1, 1)?,
        deal_ms: read::option(o, "dealMs", 0, 60_000, 1800)?,
        decide_ms: read::option(o, "decideMs", 100, 120_000, 12_000)?,
        again_ms: read::option(o, "againMs", 100, 120_000, 6000)?,
        reveal_ms: read::option(o, "revealMs", 0, 10_000, 500)?,
        dealer_ms: read::option(o, "dealerMs", 0, 10_000, 700)?,
        pay_ms: read::option(o, "payMs", 0, 60_000, 4000)?,
    })
}

impl Options {
    pub fn to_json(&self) -> Json {
        let values = [
            self.hands,
            self.finish,
            self.ante,
            self.cap,
            self.push,
            self.deal_ms,
            self.decide_ms,
            self.again_ms,
            self.reveal_ms,
            self.dealer_ms,
            self.pay_ms,
        ];
        Json::obj(
            OPTION_KEYS
                .iter()
                .zip(values)
                .map(|(k, v)| (*k, Json::Int(v))),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Deal,
    Decide,
    Reveal,
    Dealer,
    Pay,
    Done,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Stage::Deal => "deal",
            Stage::Decide => "decide",
            Stage::Reveal => "reveal",
            Stage::Dealer => "dealer",
            Stage::Pay => "pay",
            Stage::Done => "done",
        }
    }
}

/// `Backer`: backing the dealer this hand; `Out`: not in a tie hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    In,
    Stood,
    Bust,
    Backer,
    Out,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::In => "in",
            Status::Stood => "stood",
            Status::Bust => "bust",
            Status::Backer => "backer",
            Status::Out => "out",
        }
    }

    fn parse(s: &str) -> Option<Status> {
        [
            Status::In,
            Status::Stood,
            Status::Bust,
            Status::Backer,
            Status::Out,
        ]
        .into_iter()
        .find(|x| x.as_str() == s)
    }
}

/// A sealed choice: `hit`, `stand`, or `dealer` (back the dealer).
fn parse_choice(key: Option<&str>) -> Option<&'static str> {
    ["hit", "stand", "dealer"]
        .into_iter()
        .find(|c| Some(*c) == key)
}

/// How a hand's pot went.
const OUTCOMES: [&str; 5] = ["single", "shared", "backers", "push", "rolled"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub hands: i64,
    /// Hands that went each way, in the order of `OUTCOMES`.
    pub by: [i64; 5],
    pub backs: Vec<i64>,
    pub back_wins: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub o: Options,
    pub seats: usize,
    pub hand: u32,
    /// Decision round within the hand, 0-based.
    pub step: u32,
    pub stage: Stage,
    pub scores: Vec<i64>,
    pub pot: i64,
    pub carried: i64,
    pub hands: Vec<Vec<Card>>,
    pub status: Vec<Status>,
    pub hits: Vec<i64>,
    pub dealer: Vec<Card>,
    pub last: Vec<Option<String>>,
    pub gains: Option<Vec<i64>>,
    pub outcome: Option<&'static str>,
    pub paid_pot: i64,
    pub stats: Stats,
    pub kit: Kit,
}

/// The top two of six are paid (one at fewer than four seats).
pub fn paid_of(seats: usize) -> u8 {
    if seats >= 4 {
        2
    } else {
        1
    }
}

fn tie_hand(s: &State) -> bool {
    s.kit.tie.is_some()
}

fn weight_at(s: &State) -> i64 {
    if tie_hand(s) {
        0
    } else if pot_weight(s.kit.shape, s.hand) > 1 {
        s.o.finish
    } else {
        1
    }
}

/// What every seat puts in this hand: nothing in the tie hand.
pub fn ante_of(s: &State) -> i64 {
    s.o.ante * weight_at(s)
}

fn still_in(s: &State, seat: Seat) -> bool {
    seat < s.seats && s.status[seat] == Status::In
}

fn may_back(s: &State) -> bool {
    s.step == 0 && !tie_hand(s)
}

/// The engine's round a phase belongs to: one for each moment that draws. The deal is the hand's
/// first; each decision round is the next, and the phases after it (the reveal, the dealer's
/// turn, the pay) stay in it, so the hits and the dealer's cards are drawn from a seed the chain
/// fixes only after that decision round's seals have opened.
pub fn opening(s: &State) -> u32 {
    let decided = match s.stage {
        Stage::Deal => false,
        Stage::Decide => true,
        _ => s.kit.opened.is_some(),
    };
    s.hand * SPAN + if decided { 1 + s.step } else { 0 }
}

/// The split: the winners, each seat's gain, what the division leaves, and how the pot went.
pub fn settle(
    hands: &[Vec<Card>],
    status: &[Status],
    dealer: &[Card],
    pot: i64,
    push: bool,
) -> (Vec<i64>, i64, &'static str) {
    let bar = rank2(dealer);
    let ranks: Vec<i64> = hands
        .iter()
        .zip(status)
        .map(|(h, x)| if *x == Status::Stood { rank2(h) } else { 0 })
        .collect();
    let top = ranks
        .iter()
        .copied()
        .filter(|&r| r > 0 && r > bar)
        .max()
        .unwrap_or(0);
    let mut winners: Vec<Seat> = (0..hands.len())
        .filter(|&s| ranks[s] > 0 && ranks[s] > bar && ranks[s] == top)
        .collect();
    let outcome = if !winners.is_empty() {
        if winners.len() == 1 {
            "single"
        } else {
            "shared"
        }
    } else {
        let level = bar > 0 && ranks.contains(&bar);
        let backers: Vec<Seat> = (0..hands.len())
            .filter(|&s| status[s] == Status::Backer)
            .collect();
        if !backers.is_empty() && !(push && level) {
            winners = backers;
            "backers"
        } else if level {
            "push"
        } else {
            "rolled"
        }
    };
    let mut gains = vec![0; hands.len()];
    if winners.is_empty() {
        return (gains, pot, outcome);
    }
    let each = pot / winners.len() as i64;
    for &seat in &winners {
        gains[seat] = each;
    }
    (gains, pot - each * winners.len() as i64, outcome)
}

/// The tie hand's order, in millionths: a hand over the dealer first, then the better hand.
fn tie_keys(hands: &[Vec<Card>], status: &[Status], dealer: &[Card]) -> Vec<i64> {
    let bar = rank2(dealer);
    hands
        .iter()
        .zip(status)
        .map(|(h, x)| {
            let r = rank2(h);
            if *x != Status::Stood || r == 0 {
                0
            } else {
                (if r > bar { 100_000_000 } else { 0 }) + r * 500_000
            }
        })
        .collect()
}

fn ante_cues(n: usize, amount: i64) -> Vec<Cue> {
    if amount <= 0 {
        return Vec::new();
    }
    (0..n)
        .map(|seat| {
            Cue::new("ante", seat as i64 * 40, 320)
                .seat(seat)
                .target("pot")
                .amount(amount)
        })
        .collect()
}

fn deal(s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
    let n = s.seats as i64;
    let hands: Vec<Vec<Card>> = (0..s.seats)
        .map(|seat| {
            if kit_plays(&s.kit, seat) {
                vec![draw(rng), draw(rng)]
            } else {
                Vec::new()
            }
        })
        .collect();
    let dealer = vec![draw(rng)];
    // A natural stands at once: nothing beats it.
    let status: Vec<Status> = hands
        .iter()
        .enumerate()
        .map(|(seat, h)| {
            if !kit_plays(&s.kit, seat) {
                Status::Out
            } else if is_natural(h) {
                Status::Stood
            } else {
                Status::In
            }
        })
        .collect();
    let mut cues = Vec::new();
    for (seat, h) in hands.iter().enumerate() {
        for i in 0..h.len() as i64 {
            cues.push(Cue::new("deal", 120 * (seat as i64 + i * n), 240).seat(seat));
        }
    }
    cues.push(Cue::new("deal", 120 * 2 * n, 240).target("dealer-hand"));
    let next = State {
        step: 0,
        hits: vec![0; s.seats],
        hands,
        dealer,
        gains: None,
        outcome: None,
        kit: kit_round(&s.kit, s.kit.round),
        status,
        ..s.clone()
    };
    if next.status.contains(&Status::In) {
        return (
            State {
                stage: Stage::Decide,
                ..next
            },
            cues,
        );
    }
    dealer_turn(&next, rng, cues)
}

/// The round opens: every choice at once, then each hit's card drawn, one seat at a time.
fn open_choices(s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
    let mut next = s.clone();
    let mut cues = Vec::new();
    let mut n = 0;
    for seat in 0..s.seats {
        if !still_in(s, seat) {
            continue;
        }
        // A seat that sealed nothing stands.
        let c = parse_choice(s.kit.choice[seat].as_deref()).unwrap_or("stand");
        next.last[seat] = Some(c.to_string());
        let at = 200 + s.o.reveal_ms * n;
        n += 1;
        match c {
            "dealer" => {
                next.status[seat] = Status::Backer;
                next.stats.backs[seat] += 1;
            }
            "stand" => next.status[seat] = Status::Stood,
            _ => {
                next.hands[seat].push(draw(rng));
                next.hits[seat] += 1;
                let t = total(&next.hands[seat]).0;
                if t > 21 {
                    next.status[seat] = Status::Bust;
                } else if t == 21 || next.hits[seat] >= s.o.cap {
                    next.status[seat] = Status::Stood;
                }
            }
        }
        let mut cue = Cue::new("reveal", at, 360).seat(seat).target(c);
        if c == "hit" {
            cue = cue.data(Json::obj([("cards", Json::Int(1))]));
        }
        cues.push(cue);
        if next.status[seat] == Status::Bust {
            cues.push(Cue::new("bust", at + 300, 400).seat(seat));
        }
    }
    next.stage = Stage::Reveal;
    next.kit = kit_open(&s.kit);
    (next, cues)
}

/// The dealer's turn: its cards drawn now, after every seat has finished.
fn dealer_turn(s: &State, rng: &mut Rng, mut cues: Vec<Cue>) -> (State, Vec<Cue>) {
    let mut dealer = s.dealer.clone();
    // At most twelve cards crawl from 2 to 17; the bound only keeps a damaged state from looping.
    while (dealer.len() < 2 || total(&dealer).0 < 17) && dealer.len() < 24 {
        dealer.push(draw(rng));
    }
    for i in 0..dealer.len().saturating_sub(1) as i64 {
        cues.push(Cue::new("dealer", 300 + s.o.dealer_ms * i, 420).target("dealer-hand"));
    }
    let next = State {
        stage: Stage::Dealer,
        status: s
            .status
            .iter()
            .map(|x| if *x == Status::In { Status::Stood } else { *x })
            .collect(),
        dealer,
        ..s.clone()
    };
    (next, cues)
}

fn settle_hand(s: &State) -> (State, Vec<Cue>) {
    if tie_hand(s) {
        let keys = tie_keys(&s.hands, &s.status, &s.dealer);
        let next = State {
            stage: Stage::Pay,
            gains: Some(vec![0; s.seats]),
            outcome: None,
            paid_pot: 0,
            kit: kit_settle_tie(&s.kit, &keys),
            ..s.clone()
        };
        return (next, vec![Cue::new("rank", 60, 400)]);
    }
    let (gains, left, outcome) = settle(&s.hands, &s.status, &s.dealer, s.pot, s.o.push == 1);
    let last_hand = i64::from(s.hand) == s.o.hands - 1;
    let mut stats = s.stats.clone();
    stats.hands += 1;
    if let Some(i) = OUTCOMES.iter().position(|o| *o == outcome) {
        stats.by[i] += 1;
    }
    if outcome == "backers" {
        for seat in 0..s.seats {
            if s.status[seat] == Status::Backer {
                stats.back_wins[seat] += 1;
            }
        }
    }
    let scores: Vec<i64> = s.scores.iter().zip(&gains).map(|(x, g)| x + g).collect();
    let mut cues = Vec::new();
    if gains.iter().all(|&g| g == 0) {
        cues.push(Cue::new("carry", 0, 700).target("pot").amount(s.pot).text(
            if outcome == "push" {
                "PUSH"
            } else {
                "POT ROLLS"
            },
        ));
    }
    for (seat, &g) in gains.iter().enumerate() {
        if g > 0 {
            cues.push(
                Cue::new("win", 80 + seat as i64 * 40, 700)
                    .seat(seat)
                    .amount(g)
                    .target("pot"),
            );
            cues.push(Cue::new("score", 800, 500).seat(seat).amount(g));
        }
    }
    let mut order: Vec<Seat> = (0..s.seats).collect();
    order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then(a.cmp(&b)));
    cues.push(Cue::new("rank", 1300, 400).data(Json::obj([("order", Json::arr(order))])));
    let next = State {
        stage: Stage::Pay,
        gains: Some(gains),
        outcome: Some(outcome),
        stats,
        paid_pot: s.pot,
        scores,
        pot: if last_hand { 0 } else { left },
        ..s.clone()
    };
    (next, cues)
}

fn next_hand(s: &State) -> (State, Vec<Cue>) {
    let done = State {
        stage: Stage::Done,
        ..s.clone()
    };
    if tie_hand(s) {
        return (done, Vec::new());
    }
    let hand = s.hand + 1;
    let clear = State {
        step: 0,
        hands: vec![Vec::new(); s.seats],
        status: vec![Status::In; s.seats],
        hits: vec![0; s.seats],
        dealer: Vec::new(),
        gains: None,
        outcome: None,
        stage: Stage::Deal,
        ..s.clone()
    };
    if i64::from(hand) >= s.o.hands {
        let tied = tied_for_paid(&s.scores, paid_of(s.seats) as usize);
        if tied.len() < 2 {
            return (done, Vec::new());
        }
        let kit = kit_tie(&s.kit, &tied);
        let next = State {
            hand: rounds_of(kit.shape),
            kit,
            pot: 0,
            carried: 0,
            ..clear
        };
        return (
            next,
            vec![Cue::new("callout", 0, 900).text("TIED: ONE MORE HAND")],
        );
    }
    let mut next = State {
        hand,
        kit: kit_round(&s.kit, hand),
        carried: s.pot,
        ..clear
    };
    next.pot = s.pot + s.seats as i64 * ante_of(&next);
    let cues = ante_cues(s.seats, ante_of(&next));
    (next, cues)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blackjack;

fn spec(kind: &str, label: &str, keys: &str) -> ActionSpec {
    ActionSpec {
        kind: kind.into(),
        label: label.into(),
        keys: keys.into(),
        group: "Hand".into(),
        params: Vec::new(),
        targets: Some(vec![kind.to_string()]),
        target_labels: None,
        blocked: None,
    }
}

impl GameModule for Blackjack {
    type State = State;

    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Blackjack"
    }

    fn pitch(&self) -> &'static str {
        PITCH
    }

    fn seats(&self) -> SeatRange {
        SeatRange {
            min: 2,
            max: 8,
            default: 6,
        }
    }

    fn configure(&self, options: &Json) -> Result<Json, String> {
        configure(options).map(|o| o.to_json())
    }

    fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<State, String> {
        let o = configure(&config.options)?;
        let n = config.seats;
        let mut s = State {
            seats: n,
            hand: 0,
            step: 0,
            stage: Stage::Deal,
            scores: vec![0; n],
            pot: 0,
            carried: 0,
            hands: vec![Vec::new(); n],
            status: vec![Status::In; n],
            hits: vec![0; n],
            dealer: Vec::new(),
            last: vec![None; n],
            gains: None,
            outcome: None,
            paid_pot: 0,
            stats: Stats {
                hands: 0,
                by: [0; 5],
                backs: vec![0; n],
                back_wins: vec![0; n],
            },
            kit: kit_init(n, shape_of(o.hands as u32), SPARK_CAP),
            o,
        };
        s.pot = n as i64 * ante_of(&s);
        Ok(s)
    }

    fn phase(&self, s: &State) -> PhaseSpec {
        let o = &s.o;
        let acting = s.status.iter().filter(|x| **x != Status::Out).count() as i64;
        let drawn = s.dealer.len().saturating_sub(1) as i64;
        let ms = match s.stage {
            Stage::Deal => o.deal_ms,
            Stage::Decide if s.step == 0 => o.decide_ms,
            Stage::Decide => o.again_ms,
            Stage::Reveal => 500 + o.reveal_ms * acting,
            Stage::Dealer => 700 + o.dealer_ms * drawn,
            Stage::Pay => o.pay_ms,
            Stage::Done => 0,
        };
        let deciding = s.stage == Stage::Decide;
        let line = match s.stage {
            Stage::Decide if tie_hand(s) => "TIED: ONE MORE HAND",
            Stage::Decide if s.step > 0 => "HIT OR STAND",
            Stage::Decide => "HIT, STAND OR BACK",
            Stage::Deal => "NEW HAND",
            Stage::Reveal => "CARDS",
            Stage::Dealer => "DEALER DRAWS",
            Stage::Pay => "PAY",
            Stage::Done => "HEAT OVER",
        };
        // A later decision round has its own id (`decide2`, ...).
        let id = if deciding && s.step > 0 {
            format!("decide{}", s.step + 1)
        } else {
            s.stage.as_str().to_string()
        };
        let mut phase = kit_phase(
            &s.kit,
            PhaseSpec {
                id,
                kind: if deciding {
                    PhaseKind::Act
                } else {
                    PhaseKind::Show
                },
                line: line.into(),
                ms,
                sealed: deciding,
                round: s.hand,
                rounds: o.hands as u32,
                multiplier: 1,
                part: None,
                grace_ms: None,
            },
        );
        phase.round = opening(s);
        phase
    }

    fn legal(&self, s: &State, seat: Seat) -> Vec<ActionSpec> {
        if s.stage != Stage::Decide || !still_in(s, seat) {
            return Vec::new();
        }
        let mut out = vec![spec("hit", "Hit", "h"), spec("stand", "Stand", "s")];
        if may_back(s) {
            out.push(spec("dealer", "Back the dealer", "d"));
        }
        out
    }

    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Decide {
            return Err(Refusal::new("not now"));
        }
        if !still_in(s, seat) {
            return Err(Refusal::new("not in this hand"));
        }
        let Some(c) = parse_choice(Some(&action.kind)) else {
            return Err(Refusal::new("hit, stand or back the dealer"));
        };
        if c == "dealer" && !may_back(s) {
            return Err(Refusal::new("only in the first round"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, c),
            ..s.clone()
        })
    }

    fn idle(&self, _: &State, _: Seat) -> Vec<Action> {
        Vec::new()
    }

    fn advance(&self, s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
        match s.stage {
            Stage::Deal => deal(s, rng),
            Stage::Decide => open_choices(s, rng),
            Stage::Reveal if s.status.contains(&Status::In) => (
                State {
                    stage: Stage::Decide,
                    step: s.step + 1,
                    kit: kit_round(&s.kit, s.kit.round),
                    ..s.clone()
                },
                Vec::new(),
            ),
            Stage::Reveal => dealer_turn(s, rng, Vec::new()),
            Stage::Dealer => settle_hand(s),
            Stage::Pay => next_hand(s),
            Stage::Done => (s.clone(), Vec::new()),
        }
    }

    fn view(&self, s: &State, seat: Option<Seat>) -> Json {
        let own = seat.filter(|&x| x < s.seats);
        let deciding = s.stage == Stage::Decide;
        let top = s
            .hands
            .iter()
            .zip(&s.status)
            .filter(|(_, x)| **x == Status::Stood)
            .map(|(h, _)| rank2(h))
            .max()
            .unwrap_or(0);
        let best = if top == 0 {
            Json::Null
        } else {
            let seats: Vec<Seat> = (0..s.seats)
                .filter(|&k| s.status[k] == Status::Stood && rank2(&s.hands[k]) == top)
                .collect();
            Json::obj([
                ("total", Json::Int(top / 2)),
                ("natural", Json::Bool(top % 2 == 1)),
                ("seats", Json::arr(seats)),
            ])
        };
        let mine = own
            .filter(|_| deciding)
            .and_then(|x| parse_choice(s.kit.choice[x].as_deref()));
        Json::obj([
            ("stage", Json::from(s.stage.as_str())),
            ("hand", Json::from(s.hand)),
            ("hands", Json::Int(s.o.hands)),
            ("step", Json::from(s.step)),
            ("cap", Json::Int(s.o.cap)),
            ("pot", Json::Int(s.pot)),
            ("carried", Json::Int(s.carried)),
            ("ante", Json::Int(ante_of(s))),
            ("weight", Json::Int(weight_at(s))),
            ("seatHands", cards_json(&s.hands)),
            ("totals", Json::arr(s.hands.iter().map(|h| total(h).0))),
            ("natural", Json::arr(s.hands.iter().map(|h| is_natural(h)))),
            ("soft", Json::arr(s.hands.iter().map(|h| total(h).1))),
            ("status", Json::arr(s.status.iter().map(|x| x.as_str()))),
            ("hits", read::ints_json(&s.hits)),
            ("dealer", read::ints_json(&s.dealer)),
            ("dealerTotal", Json::Int(total(&s.dealer).0)),
            ("dealerNatural", Json::Bool(is_natural(&s.dealer))),
            ("last", read::choices_json(&s.last)),
            (
                "gains",
                s.gains.as_ref().map_or(Json::Null, |g| read::ints_json(g)),
            ),
            ("outcome", s.outcome.map_or(Json::Null, Json::from)),
            ("paidPot", Json::Int(s.paid_pot)),
            ("mine", mine.map_or(Json::Null, Json::from)),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(|c| deciding && c.is_some())),
            ),
            ("best", best),
            (
                "tie",
                s.kit
                    .tie
                    .as_ref()
                    .map_or(Json::Null, |t| read::seats_json(t)),
            ),
            ("paid", Json::from(paid_of(s.seats) as u32)),
            ("push", Json::Bool(s.o.push == 1)),
            ("kit", kit_view(&s.kit, own, None)),
        ])
    }

    fn scores(&self, s: &State) -> Vec<i64> {
        s.scores.clone()
    }

    fn done(&self, s: &State) -> bool {
        s.stage == Stage::Done
    }

    fn paid(&self, seats: usize) -> Option<u8> {
        Some(paid_of(seats))
    }

    fn ready(&self, s: &State, seat: Seat) -> Option<bool> {
        Some(s.stage != Stage::Decide || !still_in(s, seat) || s.kit.choice[seat].is_some())
    }

    fn tiebreak(&self, s: &State) -> Option<Vec<i64>> {
        Some(s.kit.order.clone())
    }

    fn state_json(&self, s: &State) -> Json {
        let mut stats = vec![
            ("hands", Json::Int(s.stats.hands)),
            ("backs", read::ints_json(&s.stats.backs)),
            ("backWins", read::ints_json(&s.stats.back_wins)),
        ];
        stats.extend(
            OUTCOMES
                .iter()
                .zip(s.stats.by)
                .map(|(k, v)| (*k, Json::Int(v))),
        );
        Json::obj([
            ("o", s.o.to_json()),
            ("seats", Json::from(s.seats)),
            ("hand", Json::from(s.hand)),
            ("step", Json::from(s.step)),
            ("stage", Json::from(s.stage.as_str())),
            ("scores", read::ints_json(&s.scores)),
            ("pot", Json::Int(s.pot)),
            ("carried", Json::Int(s.carried)),
            ("hands", cards_json(&s.hands)),
            ("status", Json::arr(s.status.iter().map(|x| x.as_str()))),
            ("hits", read::ints_json(&s.hits)),
            ("dealer", read::ints_json(&s.dealer)),
            ("last", read::choices_json(&s.last)),
            (
                "gains",
                s.gains.as_ref().map_or(Json::Null, |g| read::ints_json(g)),
            ),
            ("outcome", s.outcome.map_or(Json::Null, Json::from)),
            ("paidPot", Json::Int(s.paid_pot)),
            ("stats", Json::obj(stats)),
            ("kit", s.kit.to_json(Keys::Millionths)),
        ])
    }
}

fn cards_json(hands: &[Vec<Card>]) -> Json {
    Json::Arr(hands.iter().map(|h| read::ints_json(h)).collect())
}

/// The sum of every seat's ante over the heat: the most the scores can add up to.
pub fn antes(o: &Options, seats: usize) -> i64 {
    let shape = shape_of(o.hands as u32);
    (0..o.hands as u32)
        .map(|h| {
            let w = if pot_weight(shape, h) > 1 {
                o.finish
            } else {
                1
            };
            o.ante * w * seats as i64
        })
        .sum()
}

/// `state_json` read back. None if the JSON is not a state this game writes, or holds amounts no
/// heat of these options could reach.
pub fn state_from_json(j: &Json) -> Option<State> {
    let o = configure(j.get("o")?).ok()?;
    let seats = read::index(j, "seats")?;
    if !(2..=8).contains(&seats) {
        return None;
    }
    let stats = j.get("stats")?;
    let mut by = [0; 5];
    for (i, key) in OUTCOMES.iter().enumerate() {
        by[i] = read::int(stats, key)?;
    }
    let cards =
        |j: &Json| read::ints(j).filter(|h| h.len() <= 24 && h.iter().all(|c| (0..52).contains(c)));
    let s = State {
        seats,
        hand: u32::try_from(read::int(j, "hand")?).ok()?,
        step: u32::try_from(read::int(j, "step")?).ok()?,
        stage: [
            Stage::Deal,
            Stage::Decide,
            Stage::Reveal,
            Stage::Dealer,
            Stage::Pay,
            Stage::Done,
        ]
        .into_iter()
        .find(|x| Some(x.as_str()) == j.get("stage").and_then(Json::as_str))?,
        scores: read::ints(j.get("scores")?)?,
        pot: read::int(j, "pot")?,
        carried: read::int(j, "carried")?,
        hands: read::lists(j.get("hands")?, cards)?,
        status: read::lists(j.get("status")?, |x| Status::parse(x.as_str()?))?,
        hits: read::ints(j.get("hits")?)?,
        dealer: cards(j.get("dealer")?)?,
        last: read::choices(j.get("last")?)?,
        gains: read::nullable(j.get("gains")?, read::ints)?,
        outcome: read::nullable(j.get("outcome")?, |x| {
            OUTCOMES.into_iter().find(|o| Some(*o) == x.as_str())
        })?,
        paid_pot: read::int(j, "paidPot")?,
        stats: Stats {
            hands: read::int(stats, "hands")?,
            by,
            backs: read::ints(stats.get("backs")?)?,
            back_wins: read::ints(stats.get("backWins")?)?,
        },
        kit: Kit::from_json(j.get("kit")?, seats, Keys::Millionths)?,
        o,
    };
    let most = antes(&s.o, seats);
    let sized = [
        s.scores.len(),
        s.hands.len(),
        s.status.len(),
        s.hits.len(),
        s.last.len(),
        s.stats.backs.len(),
        s.stats.back_wins.len(),
    ]
    .iter()
    .all(|&n| n == seats)
        && s.gains.as_ref().is_none_or(|g| g.len() == seats);
    let small = |v: &[i64]| v.iter().all(|x| (0..=1000).contains(x));
    let bounded = (0..=most).contains(&s.pot)
        && (0..=most).contains(&s.carried)
        && (0..=most).contains(&s.paid_pot)
        && s.scores.iter().all(|c| (0..=most).contains(c))
        && s.gains
            .as_ref()
            .is_none_or(|g| g.iter().all(|x| (0..=most).contains(x)))
        && small(&s.hits)
        && small(&s.stats.backs)
        && small(&s.stats.back_wins)
        && small(&s.stats.by)
        && (0..=1000).contains(&s.stats.hands)
        && s.step < SPAN - 1
        && s.hand <= 64
        && s.kit.shape == shape_of(s.o.hands as u32)
        && s.kit.cap == SPARK_CAP;
    (sized && bounded && Blackjack.state_json(&s) == *j).then_some(s)
}

/// The house seat (`app/games/blackjack/src/game.ts`, `blThumb`, with a random move one time in
/// ten): back the dealer on 12 to 16 against a 10 or an ace; else hit while another seat stands
/// higher or the hand is under 18.
pub fn house(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if s.stage != Stage::Decide || !still_in(s, seat) {
        return Vec::new();
    }
    let can_back = may_back(s);
    if rng.int(10) == 0 {
        let options: &[&str] = if can_back {
            &["hit", "stand", "dealer"]
        } else {
            &["hit", "stand"]
        };
        return vec![Action::new(options[rng.int(options.len() as u64) as usize])];
    }
    let t = total(&s.hands[seat]).0;
    let up = s.dealer.first().map_or(0, |&c| pips(c));
    if can_back && (12..=16).contains(&t) && (up == 10 || up == 1) {
        return vec![Action::new("dealer")];
    }
    let to_beat = (0..s.seats)
        .filter(|&k| k != seat && s.status[k] == Status::Stood)
        .map(|k| rank2(&s.hands[k]))
        .max()
        .unwrap_or(0);
    let hit = rank2(&s.hands[seat]) < to_beat || t < 18;
    vec![Action::new(if hit { "hit" } else { "stand" })]
}
