//! The hand's public state (POKER-HEADSUP §5): everything in it a validator may hold. Pubkeys,
//! ciphertexts, token-posted flags, owed positions, public bets, revealed cards, the phase and
//! its deadline context — never a card secret, a permutation, a shuffle proof witness, or a
//! plaintext unrevealed card. §5's invariants are testable properties of this type: the deny
//! list in `tests/privacy.rs` walks `state_json` and the served view looking for them.
#![forbid(unsafe_code)]

use crate::rules::{Chips, Round, Settlement, SEATS};
use mine_core::{Hash, Json};
use mine_poker_crypto::deck::{Cipher, CARDS};
use mine_poker_crypto::group::{self, G1};
use std::collections::BTreeMap;

/// The phase machine (§4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Each seat posts `key{pub,pop}`.
    Keys,
    /// Seat `i` posts `shuffle{deck,proof}` — shuffles happen in roster order.
    Shuffle(usize),
    /// Each seat posts `token` for the two opponent hole positions.
    Holes,
    /// A betting street: 0 preflop, 1 flop, 2 turn, 3 river.
    Street(usize),
    /// A board reveal: 1 flop {4,5,6}, 2 turn {7}, 3 river {8}. Each seat posts `token`.
    Board(usize),
    /// All remaining board positions at once, after an all-in.
    Runout,
    /// Each live seat posts `token` for `{0..4}` or `muck`.
    Showdown,
    /// Terminal: `terminal` holds the settlement.
    Done,
}

/// The provisional limits a hand is configured with (§4.5): options, not constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub key_ms: i64,
    pub shuffle_ms: i64,
    pub token_ms: i64,
    pub act_ms: i64,
    pub show_ms: i64,
    /// `poker_call_max`: the largest call's canonical bytes.
    pub call_max: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            key_ms: 30_000,
            shuffle_ms: 180_000,
            token_ms: 60_000,
            act_ms: 30_000,
            show_ms: 60_000,
            call_max: 65_536,
        }
    }
}

/// What binds this hand to its chain and table (§4.4): the fields `h0` commits to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context {
    pub chain_id: Hash,
    pub rules_hash: Hash,
    pub table: u64,
    pub hand: u64,
    /// The seats' account keys in seat order.
    pub roster: Vec<Hash>,
}

impl Context {
    /// `h0`, the transcript's root.
    pub fn h0(&self) -> Hash {
        mine_poker_crypto::ctx::hand_ctx(
            &self.chain_id,
            &self.rules_hash,
            self.table,
            self.hand,
            &self.roster,
        )
    }
}

/// How a hand ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// A betting-phase fold, or a token/key/shuffle post a seat withheld past the boundary
    /// (a withhold past `Holes`, `Board`, `Runout` or `Showdown` forfeits like a fold).
    Fold,
    /// A post was missing before the betting boundary: `Keys`, `Shuffle(0)` or `Shuffle(1)`
    /// ran out with a share or shuffle absent, or `Holes` ran out with both seats silent.
    Abort,
    /// Every required post was missing at once, past the boundary: a dead hand, each seat's
    /// own contribution returned, no rake.
    DeadHand,
    /// Cards compared at showdown.
    Showdown,
}

impl Cause {
    /// The tag `state_json` and the terminal view write.
    pub fn tag(self) -> &'static str {
        match self {
            Cause::Fold => "fold",
            Cause::Abort => "abort",
            Cause::DeadHand => "dead-hand",
            Cause::Showdown => "showdown",
        }
    }

    /// `tag` read back.
    pub fn from_tag(tag: &str) -> Option<Cause> {
        match tag {
            "fold" => Some(Cause::Fold),
            "abort" => Some(Cause::Abort),
            "dead-hand" => Some(Cause::DeadHand),
            "showdown" => Some(Cause::Showdown),
            _ => None,
        }
    }
}

/// A hand's terminal settlement (POKER-HEADSUP §6): what `TableInput::SettlePot` carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub cause: Cause,
    /// The rules engine's settlement: the raked `pot`, the `weights` the rake attributes by,
    /// each seat's `pot_shares`, and the `gross` each seat leaves with before the rake lands.
    pub settlement: Settlement,
}

/// The hand's whole public state.
#[derive(Clone, Debug)]
pub struct HandState {
    /// The bound context (`h0` = `ctx.h0()`).
    pub ctx: Context,
    /// The current transcript hash `h_k`: `h0` extended by each closed phase's accepted calls.
    pub h: Hash,
    pub phase: Phase,
    /// The button's seat: `h0[0] & 1`. Posts the small blind and acts first preflop.
    pub button: usize,
    /// `Y_i`, each seat's posted key share.
    pub pubs: [Option<G1>; SEATS],
    /// `Y = Y_0 + Y_1`, once both shares are posted.
    pub joint: Option<G1>,
    /// The deck as it stands: the initial ciphertexts, then each accepted shuffle's output.
    pub deck: Option<Box<[Cipher; CARDS]>>,
    /// `shuffle` posts accepted, by seat.
    pub shuffled: [bool; SEATS],
    /// `(seat, position)` → the seat's decryption token `T_p = x_seat·U_p`.
    pub tokens: BTreeMap<(usize, u8), G1>,
    /// Position → card index, once both seats' tokens for it landed.
    pub revealed: BTreeMap<u8, u8>,
    /// The betting round in play (present from the `Holes` phase's open, when blinds commit).
    pub bets: Option<Round>,
    /// The stacks a closed street left, while no round is open (token phases).
    pub stacks_after_street: Option<[Chips; SEATS]>,
    /// Chips committed across streets, by seat.
    pub committed: [Chips; SEATS],
    /// A seat that mucked or withheld a post concedes (`forfeit` sets it for withholds).
    pub mucked: [bool; SEATS],
    /// The hashes of this phase's accepted calls, in order — they extend `h` at the close.
    pub calls: Vec<Hash>,
    /// The settlement, once terminal.
    pub terminal: Option<Terminal>,
    pub buy_in: Chips,
    /// `buy_in/200` and `buy_in/100`.
    pub sb: Chips,
    pub bb: Chips,
    pub limits: Limits,
}

impl HandState {
    /// The positions seat `i` must post a token for in this phase (`of` of its `token` call):
    /// the opponent's holes at `Holes`, every board position at `Board`/`Runout`, all four
    /// hole positions at `Showdown`.
    pub fn required(&self, seat: usize) -> Vec<u8> {
        match self.phase {
            Phase::Holes => vec![(1 - seat) as u8, (3 - seat) as u8],
            Phase::Board(1) => vec![4, 5, 6],
            Phase::Board(2) => vec![7],
            Phase::Board(3) => vec![8],
            Phase::Runout => self
                .board_positions()
                .into_iter()
                .filter(|p| !self.revealed.contains_key(p))
                .collect(),
            Phase::Showdown => vec![0, 1, 2, 3],
            _ => Vec::new(),
        }
    }

    /// Every board position for the streets the hand has reached: flop on, less if the hand is
    /// still earlier.
    fn board_positions(&self) -> Vec<u8> {
        // Runout covers the positions still to open: everything not yet publicly revealed.
        (4..=8u8).collect()
    }

    /// Whether `seat` has posted every token this phase requires of it.
    pub fn tokens_in(&self, seat: usize) -> bool {
        self.required(seat)
            .iter()
            .all(|p| self.tokens.contains_key(&(seat, *p)))
    }

    /// The phase's tag, for the `h` chain and the transcript.
    pub fn tag(&self) -> String {
        match self.phase {
            Phase::Keys => "key".into(),
            Phase::Shuffle(0) => "shuffle0".into(),
            Phase::Shuffle(1) => "shuffle1".into(),
            Phase::Shuffle(_) => "shuffle?".into(),
            Phase::Holes => "holes".into(),
            Phase::Street(0) => "preflop".into(),
            Phase::Street(1) => "flop".into(),
            Phase::Street(2) => "turn".into(),
            Phase::Street(3) => "river".into(),
            Phase::Street(_) => "street?".into(),
            Phase::Board(1) => "board:flop".into(),
            Phase::Board(2) => "board:turn".into(),
            Phase::Board(3) => "board:river".into(),
            Phase::Board(_) => "board:?".into(),
            Phase::Runout => "runout".into(),
            Phase::Showdown => "showdown".into(),
            Phase::Done => "done".into(),
        }
    }

    /// The deadline this phase runs on, in ms.
    pub fn phase_ms(&self) -> i64 {
        let l = &self.limits;
        match self.phase {
            Phase::Keys => l.key_ms,
            Phase::Shuffle(_) => l.shuffle_ms,
            Phase::Holes | Phase::Board(_) | Phase::Runout => l.token_ms,
            Phase::Street(_) => l.act_ms,
            Phase::Showdown => l.show_ms,
            Phase::Done => 0,
        }
    }

    /// Whether all three flop board cards (`{4, 5, 6}`) were publicly revealed ("no flop, no drop").
    pub fn flop_seen(&self) -> bool {
        [4u8, 5, 6].iter().all(|p| self.revealed.contains_key(p))
    }

    /// Extend `h` for the closing phase, then move to `phase`.
    pub fn enter(&mut self, phase: Phase) {
        let tag = self.tag();
        self.h = mine_poker_crypto::ctx::extend(&self.h, &tag, &self.calls);
        self.calls.clear();
        self.phase = phase;
    }
}

impl Phase {
    /// `tag` read back. None for a tag `state_json` never writes.
    pub fn from_tag(tag: &str) -> Option<Phase> {
        match tag {
            "key" => Some(Phase::Keys),
            "shuffle0" => Some(Phase::Shuffle(0)),
            "shuffle1" => Some(Phase::Shuffle(1)),
            "holes" => Some(Phase::Holes),
            "preflop" => Some(Phase::Street(0)),
            "flop" => Some(Phase::Street(1)),
            "turn" => Some(Phase::Street(2)),
            "river" => Some(Phase::Street(3)),
            "board:flop" => Some(Phase::Board(1)),
            "board:turn" => Some(Phase::Board(2)),
            "board:river" => Some(Phase::Board(3)),
            "runout" => Some(Phase::Runout),
            "showdown" => Some(Phase::Showdown),
            "done" => Some(Phase::Done),
            _ => None,
        }
    }
}

fn chips_json(j: &Json) -> Option<Chips> {
    j.as_str()?.parse().ok()
}

fn chips2(j: &Json) -> Option<[Chips; SEATS]> {
    let a = j.as_arr()?;
    Some([chips_json(a.first()?)?, chips_json(a.get(1)?)?])
}

fn int_field(o: &Json, key: &str) -> Option<i64> {
    o.get(key)?.as_int()
}

/// `state_json` read back: the leaf's state is a JSON this game writes, and a view checked
/// against the leaf reconstructs the same state (`chain/table`'s `Port::state_from_json`).
/// None for a JSON that is not one this game writes.
pub fn state_from_json(j: &Json) -> Option<HandState> {
    let h = crate::hand::hex32(j.get("h")?.as_str()?).ok()?;
    let phase = Phase::from_tag(j.get("phase")?.as_str()?)?;
    let ctx_j = j.get("ctx")?;
    let roster: Vec<Hash> = ctx_j
        .get("roster")?
        .as_arr()?
        .iter()
        .map(|k| crate::hand::hex32(k.as_str()?).ok())
        .collect::<Option<Vec<_>>>()?;
    let ctx = Context {
        chain_id: crate::hand::hex32(ctx_j.get("chainId")?.as_str()?).ok()?,
        rules_hash: crate::hand::hex32(ctx_j.get("rulesHash")?.as_str()?).ok()?,
        table: u64::try_from(ctx_j.get("table")?.as_int()?).ok()?,
        hand: u64::try_from(ctx_j.get("hand")?.as_int()?).ok()?,
        roster,
    };
    if ctx.roster.len() != SEATS {
        return None;
    }
    // The `h` chain begins at `ctx.h0()`; only a state still in the Keys phase must hold it.
    if phase == Phase::Keys && h != ctx.h0() {
        return None;
    }
    let lim = j.get("limits")?;
    let limits = Limits {
        key_ms: int_field(lim, "keyMs")?,
        shuffle_ms: int_field(lim, "shuffleMs")?,
        token_ms: int_field(lim, "tokenMs")?,
        act_ms: int_field(lim, "actMs")?,
        show_ms: int_field(lim, "showMs")?,
        call_max: usize::try_from(int_field(lim, "callMax")?).ok()?,
    };
    let pubs: Vec<Option<G1>> = j
        .get("pubs")?
        .as_arr()?
        .iter()
        .map(|p| match p {
            Json::Null => Some(None),
            Json::Str(s) => Some(Some(
                group::point_decode(&crate::hand::unhex(s).ok()?).ok()?,
            )),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let pubs: [Option<G1>; SEATS] = [*pubs.first()?, *pubs.get(1)?];
    let joint = match j.get("joint")? {
        Json::Null => None,
        Json::Str(s) => Some(group::point_decode(&crate::hand::unhex(s).ok()?).ok()?),
        _ => return None,
    };
    let deck = match j.get("deck")? {
        Json::Null => None,
        Json::Str(s) => Some(Box::new(
            mine_poker_crypto::deck::deck_decode(&crate::hand::unhex(s).ok()?).ok()?,
        )),
        _ => return None,
    };
    let bools2 = |key: &str| -> Option<[bool; SEATS]> {
        let a = j.get(key)?.as_arr()?;
        Some([a.first()?.as_bool()?, a.get(1)?.as_bool()?])
    };
    let mut tokens = BTreeMap::new();
    for t in j.get("tokens")?.as_arr()? {
        let seat = usize::try_from(t.get("seat")?.as_int()?).ok()?;
        let pos = u8::try_from(t.get("pos")?.as_int()?).ok()?;
        let token =
            group::point_decode(&crate::hand::unhex(t.get("token")?.as_str()?).ok()?).ok()?;
        if seat >= SEATS || tokens.insert((seat, pos), token).is_some() {
            return None;
        }
    }
    let mut revealed = BTreeMap::new();
    for r in j.get("revealed")?.as_arr()? {
        let pos = u8::try_from(r.get("pos")?.as_int()?).ok()?;
        let card = u8::try_from(r.get("card")?.as_int()?).ok()?;
        if card as usize >= CARDS || revealed.insert(pos, card).is_some() {
            return None;
        }
    }
    let bets = match j.get("bets") {
        None | Some(Json::Null) => None,
        Some(b) => Some(Round {
            bet: chips2(b.get("bet")?)?,
            stack: chips2(b.get("stack")?)?,
            folded: {
                let a = b.get("folded")?.as_arr()?;
                [a.first()?.as_bool()?, a.get(1)?.as_bool()?]
            },
            to_act: match b.get("toAct")? {
                Json::Null => None,
                v => Some(usize::try_from(v.as_int()?).ok()?),
            },
            min_raise: chips_json(b.get("minRaise")?)?,
            big_blind: chips_json(b.get("bigBlind")?)?,
            can_reopen: b.get("canReopen")?.as_bool()?,
            answered: {
                let a = b.get("answered")?.as_arr()?;
                [a.first()?.as_bool()?, a.get(1)?.as_bool()?]
            },
        }),
    };
    let stacks_after_street = match j.get("stacksAfterStreet")? {
        Json::Null => None,
        v => Some(chips2(v)?),
    };
    let calls: Vec<Hash> = j
        .get("calls")?
        .as_arr()?
        .iter()
        .map(|c| crate::hand::hex32(c.as_str()?).ok())
        .collect::<Option<Vec<_>>>()?;
    let terminal = match j.get("terminal") {
        None | Some(Json::Null) => None,
        Some(t) => Some(Terminal {
            cause: Cause::from_tag(t.get("cause")?.as_str()?)?,
            settlement: Settlement {
                pot: chips_json(t.get("pot")?)?,
                weights: chips2(t.get("weights")?)?,
                pot_shares: chips2(t.get("potShares")?)?,
                gross: chips2(t.get("gross")?)?,
            },
        }),
    };
    let button = usize::try_from(j.get("button")?.as_int()?).ok()?;
    if button >= SEATS {
        return None;
    }
    Some(HandState {
        ctx,
        h,
        phase,
        button,
        pubs,
        joint,
        deck,
        shuffled: bools2("shuffled")?,
        tokens,
        revealed,
        bets,
        stacks_after_street,
        committed: chips2(j.get("committed")?)?,
        mucked: bools2("mucked")?,
        calls,
        terminal,
        buy_in: chips_json(j.get("buyIn")?)?,
        sb: chips_json(j.get("sb")?)?,
        bb: chips_json(j.get("bb")?)?,
        limits,
    })
}
