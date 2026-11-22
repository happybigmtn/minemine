//! Blackjack with tokens (the owner, 2026-11-14; `app/games/blackjack/src`), on the shared kit. Six
//! hands, every one worth the same. Every seat holds tokens worth 1 to 6 (one for each hand) and
//! uses each once. A hand: every seat is dealt two cards face up and the dealer shows one. Then
//! decision rounds. In the hand's first round every playing seat seals one unused token with its
//! play, Hit, Stand or Back the dealer (a two-card 21 only stands); a seat that seals nothing burns
//! its lowest token and stands, and the hand scores it nothing. In each later round every seat
//! still in seals Hit or Stand; each hit's card is drawn after the seal. Over 21 is out; a seat on
//! 21 and a seat that has hit `cap` times stand. Then the dealer draws to 17. A hand that beats the
//! dealer scores its token (a two-card 21 beats any other 21); a push or a loss scores 0. If none
//! beats the dealer its backers score their tokens, unless a standing hand is level with the
//! dealer: a push. A tie for a paid place is played off in one hand, without tokens.
//!
//! **Every draw has its own seed on the chain.** The TypeScript numbers a phase's round by the
//! hand, and its engine draws a whole hand from one seed. A seed is public once the chain delivers
//! it, so here each moment that draws is a round of its own ([`opening`]): the deal, and each
//! decision round, whose hits and (after the last) the dealer's cards are drawn from a seed fixed
//! only after that round's seals have opened. `gen/skill.ts` numbers the TypeScript's phases the
//! same way, and nothing else differs.
use crate::kit::{
    kit_choose, kit_init, kit_open, kit_phase, kit_plays, kit_round, kit_settle_tie, kit_tie,
    kit_view, rounds_of, shape_of, tied_for_paid, Keys, Kit, SPARK_CAP,
};
use crate::read;
use mine_core::{
    Action, ActionSpec, Cue, GameModule, HeatConfig, Json, PhaseKind, PhaseSpec, Refusal, Rng,
    Seat, SeatRange,
};

pub const ID: &str = "skill-blackjack";
pub const PITCH: &str =
    "Tokens 1 to 6, one on each hand. Beat the dealer and your token is your score";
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
    /// Hands in a heat, and the tokens a seat holds: worth 1 to `hands`.
    pub hands: i64,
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

const OPTION_KEYS: [&str; 9] = [
    "hands", "cap", "push", "dealMs", "decideMs", "againMs", "revealMs", "dealerMs", "payMs",
];

pub fn configure(o: &Json) -> Result<Options, String> {
    read::known(o, &OPTION_KEYS)?;
    Ok(Options {
        hands: read::option(o, "hands", 3, 10, 6)?,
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

const PLAYS: [&str; 3] = ["hit", "stand", "dealer"];

/// A sealed choice: a play (`hit`, `stand`, or `dealer`, back the dealer), and in a hand's first
/// round the token with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub play: &'static str,
    pub token: Option<i64>,
}

/// A choice's key, as the kit holds it and an action names it: `hit-4` in a token round, `hit`
/// after.
pub fn choice_key(play: &str, token: Option<i64>) -> String {
    match token {
        Some(t) => format!("{play}-{t}"),
        None => play.to_string(),
    }
}

/// `hit`, `stand-3`, `dealer-10`: a play, then a token from 1 to 10 written plainly.
pub fn parse_choice(key: Option<&str>) -> Option<Choice> {
    let key = key?;
    let (play, token) = match key.split_once('-') {
        Some((p, t)) => {
            let ok = matches!(
                t,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10"
            );
            (
                p,
                Some(if ok {
                    t.parse::<i64>().ok()?
                } else {
                    return None;
                }),
            )
        }
        None => (key, None),
    };
    let play = PLAYS.into_iter().find(|p| *p == play)?;
    Some(Choice { play, token })
}

/// How a hand went: some hand beat the dealer, the backers scored, a push stopped them, or the
/// dealer beat every hand.
const OUTCOMES: [&str; 4] = ["players", "backers", "push", "dealer"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub hands: i64,
    /// Hands that went each way, in the order of `OUTCOMES`.
    pub by: [i64; 4],
    pub backs: Vec<i64>,
    pub back_wins: Vec<i64>,
    /// Tokens each seat burned by sealing nothing.
    pub burns: Vec<i64>,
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
    /// Each seat's unused tokens, ascending.
    pub tokens: Vec<Vec<i64>>,
    /// Each seat's token this hand once its first round has opened; 0 before, and in a tie hand.
    pub bet: Vec<i64>,
    /// Whether that token was burned (the seat sealed nothing): the hand scores 0.
    pub burned: Vec<bool>,
    /// Each seat's token in every hand paid so far: negative where it was burned.
    pub played: Vec<Vec<i64>>,
    /// What each seat scored in every hand paid so far.
    pub took: Vec<Vec<i64>>,
    pub hands: Vec<Vec<Card>>,
    pub status: Vec<Status>,
    pub hits: Vec<i64>,
    pub dealer: Vec<Card>,
    pub last: Vec<Option<String>>,
    /// The seats that acted in the round just opened.
    pub acted: Vec<bool>,
    pub gains: Option<Vec<i64>>,
    pub outcome: Option<&'static str>,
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

/// This decision round seals a token: a hand's first, outside the tie hand.
fn token_round(s: &State) -> bool {
    s.step == 0 && !tie_hand(s)
}

/// Whether a seat has a choice to make: in a token round every playing seat (a natural only
/// stands), else a seat still in.
fn chooses(s: &State, seat: Seat) -> bool {
    if s.stage != Stage::Decide || seat >= s.seats {
        return false;
    }
    if token_round(s) {
        kit_plays(&s.kit, seat)
            && matches!(s.status[seat], Status::In | Status::Stood)
            && !s.tokens[seat].is_empty()
    } else {
        s.status[seat] == Status::In
    }
}

/// The most a seat can score in a heat: every token over the dealer.
pub fn most(o: &Options) -> i64 {
    o.hands * (o.hands + 1) / 2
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

/// The split of one hand: each seat's gain and how the hand went. A seat that stood and beat the
/// dealer scores its token unless it burned; with none, the backers score theirs, unless (with
/// `push`) a standing hand is level with the dealer.
pub fn settle(
    hands: &[Vec<Card>],
    status: &[Status],
    dealer: &[Card],
    bet: &[i64],
    burned: &[bool],
    push: bool,
) -> (Vec<i64>, &'static str) {
    let bar = rank2(dealer);
    let ranks: Vec<i64> = hands
        .iter()
        .zip(status)
        .map(|(h, x)| if *x == Status::Stood { rank2(h) } else { 0 })
        .collect();
    let beats: Vec<bool> = ranks.iter().map(|&r| r > 0 && r > bar).collect();
    let gains: Vec<i64> = (0..hands.len())
        .map(|s| if beats[s] && !burned[s] { bet[s] } else { 0 })
        .collect();
    if beats.iter().any(|&b| b) {
        return (gains, "players");
    }
    let level = bar > 0 && ranks.contains(&bar);
    if status.contains(&Status::Backer) && !(push && level) {
        let backers = status
            .iter()
            .zip(bet)
            .map(|(x, &b)| if *x == Status::Backer { b } else { 0 })
            .collect();
        return (backers, "backers");
    }
    (gains, if level { "push" } else { "dealer" })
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
    // A natural stands at once: nothing beats it. It still seals a token.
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
        acted: vec![false; s.seats],
        hits: vec![0; s.seats],
        bet: vec![0; s.seats],
        burned: vec![false; s.seats],
        hands,
        dealer,
        gains: None,
        outcome: None,
        kit: kit_round(&s.kit, s.kit.round),
        status,
        ..s.clone()
    };
    let deciding = State {
        stage: Stage::Decide,
        ..next
    };
    if (0..s.seats).any(|seat| chooses(&deciding, seat)) {
        return (deciding, cues);
    }
    dealer_turn(
        &State {
            stage: s.stage,
            ..deciding
        },
        rng,
        cues,
    )
}

/// The round opens: every choice at once, then each hit's card drawn, one seat at a time.
fn open_choices(s: &State, rng: &mut Rng) -> (State, Vec<Cue>) {
    let mut next = s.clone();
    next.acted = vec![false; s.seats];
    let placing = token_round(s);
    let mut cues = Vec::new();
    let mut n = 0;
    for seat in 0..s.seats {
        if !chooses(s, seat) {
            continue;
        }
        let sealed = parse_choice(s.kit.choice[seat].as_deref());
        // A seat that sealed nothing stands; in a token round it burns its lowest token.
        let c = sealed.unwrap_or(Choice {
            play: "stand",
            token: if placing {
                s.tokens[seat].first().copied()
            } else {
                None
            },
        });
        let at = 200 + s.o.reveal_ms * n;
        n += 1;
        next.acted[seat] = true;
        let mut data: Vec<(&str, Json)> = Vec::new();
        if c.play == "hit" {
            data.push(("cards", Json::Int(1)));
        }
        if placing {
            let token = c.token.unwrap_or(0);
            next.tokens[seat].retain(|&x| x != token);
            next.bet[seat] = token;
            next.burned[seat] = sealed.is_none();
            data.push(("token", Json::Int(token)));
            if sealed.is_none() {
                next.stats.burns[seat] += 1;
                data.push(("burned", Json::Int(1)));
            }
        }
        next.last[seat] = Some(c.play.to_string());
        match c.play {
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
        let mut cue = Cue::new("reveal", at, 360).seat(seat).target(c.play);
        if !data.is_empty() {
            cue = cue.data(Json::obj(data));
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
            kit: kit_settle_tie(&s.kit, &keys),
            ..s.clone()
        };
        return (next, vec![Cue::new("rank", 60, 400)]);
    }
    let (gains, outcome) = settle(
        &s.hands,
        &s.status,
        &s.dealer,
        &s.bet,
        &s.burned,
        s.o.push == 1,
    );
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
    let mut played = s.played.clone();
    let mut took = s.took.clone();
    for seat in 0..s.seats {
        if s.bet[seat] > 0 {
            played[seat].push(if s.burned[seat] {
                -s.bet[seat]
            } else {
                s.bet[seat]
            });
            took[seat].push(gains[seat]);
        }
    }
    let mut cues = Vec::new();
    if outcome == "push" || outcome == "dealer" {
        cues.push(Cue::new("callout", 0, 700).text(if outcome == "push" {
            "PUSH"
        } else {
            "DEALER WINS"
        }));
    }
    for (seat, &g) in gains.iter().enumerate() {
        if g > 0 {
            cues.push(
                Cue::new("score", 300 + seat as i64 * 60, 500)
                    .seat(seat)
                    .amount(g),
            );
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
        scores,
        played,
        took,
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
        acted: vec![false; s.seats],
        hands: vec![Vec::new(); s.seats],
        status: vec![Status::In; s.seats],
        hits: vec![0; s.seats],
        bet: vec![0; s.seats],
        burned: vec![false; s.seats],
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
            ..clear
        };
        return (
            next,
            vec![Cue::new("callout", 0, 900).text("TIED: ONE MORE HAND")],
        );
    }
    let next = State {
        hand,
        kit: kit_round(&s.kit, hand),
        ..clear
    };
    (next, Vec::new())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blackjack;

fn label(play: &str) -> &'static str {
    match play {
        "hit" => "Hit",
        "stand" => "Stand",
        _ => "Back the dealer",
    }
}

fn row_keys(play: &str) -> &'static str {
    match play {
        "hit" => "qwertyuiop",
        "stand" => "asdfghjkl;",
        _ => "zxcvbnm,./",
    }
}

fn spec(kind: String, label: String, keys: String, targets: Vec<String>) -> ActionSpec {
    ActionSpec {
        kind,
        label,
        keys,
        group: "Hand".into(),
        params: Vec::new(),
        targets: Some(targets),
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
        let all: Vec<i64> = (1..=o.hands).collect();
        Ok(State {
            seats: n,
            hand: 0,
            step: 0,
            stage: Stage::Deal,
            scores: vec![0; n],
            tokens: vec![all; n],
            bet: vec![0; n],
            burned: vec![false; n],
            played: vec![Vec::new(); n],
            took: vec![Vec::new(); n],
            hands: vec![Vec::new(); n],
            status: vec![Status::In; n],
            hits: vec![0; n],
            dealer: Vec::new(),
            last: vec![None; n],
            acted: vec![false; n],
            gains: None,
            outcome: None,
            stats: Stats {
                hands: 0,
                by: [0; 4],
                backs: vec![0; n],
                back_wins: vec![0; n],
                burns: vec![0; n],
            },
            kit: kit_init(n, shape_of(o.hands as u32), SPARK_CAP),
            o,
        })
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
            Stage::Decide => "PICK A TOKEN, THEN HIT OR STAND",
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
        if !chooses(s, seat) {
            return Vec::new();
        }
        if !token_round(s) {
            return ["hit", "stand"]
                .into_iter()
                .map(|p| spec(p.into(), label(p).into(), p[..1].into(), vec![p.into()]))
                .collect();
        }
        let plays: &[&str] = if s.status[seat] == Status::In {
            &PLAYS
        } else {
            &["stand"]
        };
        let mut out = Vec::new();
        for &play in plays {
            for &token in &s.tokens[seat] {
                let key = row_keys(play)
                    .chars()
                    .nth(token as usize - 1)
                    .map(String::from)
                    .unwrap_or_default();
                out.push(spec(
                    choice_key(play, Some(token)),
                    format!("{} with {token}", label(play)),
                    key,
                    vec![play.into(), format!("token{token}")],
                ));
            }
        }
        out
    }

    fn apply(&self, s: &State, seat: Seat, action: &Action, _: i64) -> Result<State, Refusal> {
        if s.stage != Stage::Decide {
            return Err(Refusal::new("not now"));
        }
        if !chooses(s, seat) {
            return Err(Refusal::new("not in this hand"));
        }
        let Some(c) = parse_choice(Some(&action.kind)) else {
            return Err(Refusal::new("hit, stand or back the dealer"));
        };
        if c.play == "dealer" && !token_round(s) {
            return Err(Refusal::new("only in the first round"));
        }
        if token_round(s) != c.token.is_some() {
            return Err(Refusal::new(if token_round(s) {
                "which token?"
            } else {
                "the token is down"
            }));
        }
        if c.token.is_some_and(|t| !s.tokens[seat].contains(&t)) {
            return Err(Refusal::new("token used"));
        }
        if s.status[seat] == Status::Stood && c.play != "stand" {
            return Err(Refusal::new("a natural stands"));
        }
        Ok(State {
            kit: kit_choose(&s.kit, seat, &choice_key(c.play, c.token)),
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
                    acted: vec![false; s.seats],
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
        let mine = own
            .filter(|_| deciding)
            .and_then(|x| parse_choice(s.kit.choice[x].as_deref()))
            .map_or(Json::Null, |c| {
                Json::obj([
                    ("play", Json::from(c.play)),
                    ("token", c.token.map_or(Json::Null, Json::Int)),
                ])
            });
        Json::obj([
            ("stage", Json::from(s.stage.as_str())),
            ("hand", Json::from(s.hand)),
            ("hands", Json::Int(s.o.hands)),
            ("step", Json::from(s.step)),
            ("cap", Json::Int(s.o.cap)),
            ("tokenRound", Json::Bool(deciding && token_round(s))),
            ("tokens", lists_json(&s.tokens)),
            ("bet", read::ints_json(&s.bet)),
            ("burned", Json::arr(s.burned.iter().copied())),
            ("played", lists_json(&s.played)),
            ("took", lists_json(&s.took)),
            ("seatHands", lists_json(&s.hands)),
            ("totals", Json::arr(s.hands.iter().map(|h| total(h).0))),
            ("natural", Json::arr(s.hands.iter().map(|h| is_natural(h)))),
            ("soft", Json::arr(s.hands.iter().map(|h| total(h).1))),
            ("status", Json::arr(s.status.iter().map(|x| x.as_str()))),
            ("hits", read::ints_json(&s.hits)),
            ("dealer", read::ints_json(&s.dealer)),
            ("dealerTotal", Json::Int(total(&s.dealer).0)),
            ("dealerNatural", Json::Bool(is_natural(&s.dealer))),
            ("last", read::choices_json(&s.last)),
            ("acted", Json::arr(s.acted.iter().copied())),
            (
                "gains",
                s.gains.as_ref().map_or(Json::Null, |g| read::ints_json(g)),
            ),
            ("outcome", s.outcome.map_or(Json::Null, Json::from)),
            ("mine", mine),
            (
                "sealed",
                Json::arr(s.kit.choice.iter().map(|c| deciding && c.is_some())),
            ),
            ("choosing", Json::arr((0..s.seats).map(|k| chooses(s, k)))),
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
        Some(!chooses(s, seat) || s.kit.choice[seat].is_some())
    }

    fn tiebreak(&self, s: &State) -> Option<Vec<i64>> {
        Some(s.kit.order.clone())
    }

    fn state_json(&self, s: &State) -> Json {
        let mut stats = vec![
            ("hands", Json::Int(s.stats.hands)),
            ("backs", read::ints_json(&s.stats.backs)),
            ("backWins", read::ints_json(&s.stats.back_wins)),
            ("burns", read::ints_json(&s.stats.burns)),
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
            ("tokens", lists_json(&s.tokens)),
            ("bet", read::ints_json(&s.bet)),
            ("burned", Json::arr(s.burned.iter().copied())),
            ("played", lists_json(&s.played)),
            ("took", lists_json(&s.took)),
            ("hands", lists_json(&s.hands)),
            ("status", Json::arr(s.status.iter().map(|x| x.as_str()))),
            ("hits", read::ints_json(&s.hits)),
            ("dealer", read::ints_json(&s.dealer)),
            ("last", read::choices_json(&s.last)),
            ("acted", Json::arr(s.acted.iter().copied())),
            (
                "gains",
                s.gains.as_ref().map_or(Json::Null, |g| read::ints_json(g)),
            ),
            ("outcome", s.outcome.map_or(Json::Null, Json::from)),
            ("stats", Json::obj(stats)),
            ("kit", s.kit.to_json(Keys::Millionths)),
        ])
    }
}

fn lists_json(lists: &[Vec<i64>]) -> Json {
    Json::Arr(lists.iter().map(|h| read::ints_json(h)).collect())
}

/// Whether a seat's tokens are whole: what it holds ascending, what it has played (and this
/// hand's token) each once, none twice, every one from 1 to `hands`.
fn tokens_whole(o: &Options, tokens: &[i64], played: &[i64], bet: i64) -> bool {
    let in_range = |t: i64| (1..=o.hands).contains(&t);
    if !played
        .iter()
        .all(|&t| t != 0 && in_range(t.saturating_abs()))
        || !tokens.iter().all(|&t| in_range(t))
        || !tokens.windows(2).all(|w| w[0] < w[1])
    {
        return false;
    }
    let mut seen: Vec<i64> = tokens.to_vec();
    seen.extend(played.iter().map(|t| t.abs()));
    if bet != 0 {
        seen.push(bet);
    }
    let count = seen.len();
    seen.sort_unstable();
    seen.dedup();
    seen.len() == count && seen.iter().all(|&t| in_range(t)) && (count as i64) <= o.hands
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
    let mut by = [0; 4];
    for (i, key) in OUTCOMES.iter().enumerate() {
        by[i] = read::int(stats, key)?;
    }
    let cards =
        |j: &Json| read::ints(j).filter(|h| h.len() <= 24 && h.iter().all(|c| (0..52).contains(c)));
    let small_list = |j: &Json| read::ints(j).filter(|v| v.len() <= 10);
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
        tokens: read::lists(j.get("tokens")?, small_list)?,
        bet: read::ints(j.get("bet")?)?,
        burned: read::bools(j.get("burned")?)?,
        played: read::lists(j.get("played")?, small_list)?,
        took: read::lists(j.get("took")?, small_list)?,
        hands: read::lists(j.get("hands")?, cards)?,
        status: read::lists(j.get("status")?, |x| Status::parse(x.as_str()?))?,
        hits: read::ints(j.get("hits")?)?,
        dealer: cards(j.get("dealer")?)?,
        last: read::choices(j.get("last")?)?,
        acted: read::bools(j.get("acted")?)?,
        gains: read::nullable(j.get("gains")?, read::ints)?,
        outcome: read::nullable(j.get("outcome")?, |x| {
            OUTCOMES.into_iter().find(|o| Some(*o) == x.as_str())
        })?,
        stats: Stats {
            hands: read::int(stats, "hands")?,
            by,
            backs: read::ints(stats.get("backs")?)?,
            back_wins: read::ints(stats.get("backWins")?)?,
            burns: read::ints(stats.get("burns")?)?,
        },
        kit: Kit::from_json(j.get("kit")?, seats, Keys::Millionths)?,
        o,
    };
    let most = most(&s.o);
    let sized = [
        s.scores.len(),
        s.tokens.len(),
        s.bet.len(),
        s.burned.len(),
        s.played.len(),
        s.took.len(),
        s.hands.len(),
        s.status.len(),
        s.hits.len(),
        s.last.len(),
        s.acted.len(),
        s.stats.backs.len(),
        s.stats.back_wins.len(),
        s.stats.burns.len(),
    ]
    .iter()
    .all(|&n| n == seats)
        && s.gains.as_ref().is_none_or(|g| g.len() == seats);
    let small = |v: &[i64]| v.iter().all(|x| (0..=1000).contains(x));
    // A seat scores only its tokens over the dealer: its score is the sum of what it took.
    // Once a hand is paid its token is among those played.
    let paid = matches!(s.stage, Stage::Pay | Stage::Done);
    let tokens_hold = || {
        (0..seats).all(|k| {
            (0..=s.o.hands).contains(&s.bet[k])
                && tokens_whole(&s.o, &s.tokens[k], &s.played[k], if paid { 0 } else { s.bet[k] })
                && s.played[k].len() == s.took[k].len()
                && s.took[k]
                    .iter()
                    .zip(&s.played[k])
                    .all(|(&g, &t)| g == 0 || (t > 0 && g == t))
                && s.scores[k] == s.took[k].iter().sum::<i64>()
                // No token is down before a hand's first round has opened, nor in the tie hand.
                && (s.bet[k] == 0
                    || !(s.stage == Stage::Deal
                        || (s.stage == Stage::Decide && s.step == 0)
                        || s.kit.tie.is_some()))
                // A paid hand's gain is the last thing the seat took.
                && (!paid
                    || s.kit.tie.is_some()
                    || s.bet[k] == 0
                    || s.gains.as_ref().and_then(|g| g.get(k)) == s.took[k].last())
                // A choice in the round being chosen is one the seat could have made.
                && (s.stage != Stage::Decide
                    || s.kit.choice[k].as_deref().is_none_or(|key| {
                        Blackjack.apply(&s, k, &Action::new(key), 0).is_ok()
                    }))
        })
    };
    let bounded = s.scores.iter().all(|c| (0..=most).contains(c))
        && s.gains
            .as_ref()
            .is_none_or(|g| g.iter().all(|x| (0..=s.o.hands).contains(x)))
        && small(&s.hits)
        && small(&s.stats.backs)
        && small(&s.stats.back_wins)
        && small(&s.stats.burns)
        && small(&s.stats.by)
        && (0..=1000).contains(&s.stats.hands)
        && s.step < SPAN - 1
        && s.hand <= 64
        && s.kit.shape == shape_of(s.o.hands as u32)
        && s.kit.cap == SPARK_CAP;
    (sized && bounded && tokens_hold() && Blackjack.state_json(&s) == *j).then_some(s)
}

/// What is played for a seat that sealed a choice and did not reveal it (`Play::withheld`): in a
/// hand's first round it stands with its highest unused token, which the miss then scores nothing
/// for. The game's own move for a seat with no choice would burn its lowest token, and a seat that
/// sealed its 6, watched the others' reveals and then withheld would keep its 6 for that price.
/// In a later round nothing: it stands, as a seat with no choice does.
pub fn withheld(s: &State, seat: Seat) -> Vec<Action> {
    if !chooses(s, seat) || !token_round(s) {
        return Vec::new();
    }
    s.tokens[seat]
        .last()
        .map(|&top| vec![Action::new(&choice_key("stand", Some(top)))])
        .unwrap_or_default()
}

/// How a hand stands against the dealer's card, as the rule of thumb reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    Strong,
    Fair,
    Weak,
}

/// Strong: a natural, 19 or more, or 10 or 11 against 2 to 9; weak: 12 to 16 against 7 or more
/// (an ace among them); fair otherwise (`blStrength`).
pub fn strength(t: i64, natural: bool, up: i64) -> Strength {
    if natural || t >= 19 || ((t == 10 || t == 11) && (2..=9).contains(&up)) {
        Strength::Strong
    } else if (12..=16).contains(&t) && (up >= 7 || up == 1) {
        Strength::Weak
    } else {
        Strength::Fair
    }
}

/// The token the rule of thumb puts on a hand: the biggest on a strong one, the smallest on a
/// weak one, else the middle one (`blTokenFor`).
pub fn token_for(tokens: &[i64], s: Strength) -> Option<i64> {
    match s {
        Strength::Strong => tokens.last().copied(),
        Strength::Weak => tokens.first().copied(),
        Strength::Fair => tokens.get((tokens.len().max(1) - 1) / 2).copied(),
    }
}

/// The stopping rule: hit under 17, but stand on 13 to 16 when the dealer shows 2 to 6.
pub fn hits(t: i64, up: i64) -> bool {
    t < 17 && !(t >= 13 && (2..=6).contains(&up))
}

/// The house seat (`app/games/blackjack/src/game.ts`, `blThumb`, with a random move one time in
/// ten): the stopping rule above, and the token by the hand's strength.
pub fn house(s: &State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
    if !chooses(s, seat) {
        return Vec::new();
    }
    let placing = token_round(s);
    let natural = s.status[seat] == Status::Stood;
    if rng.int(10) == 0 {
        let options: &[&str] = if natural {
            &["stand"]
        } else if placing {
            &PLAYS
        } else {
            &["hit", "stand"]
        };
        let play = options[rng.int(options.len() as u64) as usize];
        let token = placing.then(|| s.tokens[seat][rng.int(s.tokens[seat].len() as u64) as usize]);
        return vec![Action::new(&choice_key(play, token))];
    }
    let t = total(&s.hands[seat]).0;
    let up = s.dealer.first().map_or(0, |&c| pips(c));
    let play = if natural || !hits(t, up) {
        "stand"
    } else {
        "hit"
    };
    let token = if placing {
        token_for(&s.tokens[seat], strength(t, is_natural(&s.hands[seat]), up))
    } else {
        None
    };
    vec![Action::new(&choice_key(play, token))]
}
