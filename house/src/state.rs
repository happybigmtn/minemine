//! The house layer's state and what it does in a block, beside the table layer's (`mine-table`)
//! and in the same order:
//!
//! 1. [`Houses::begin`]: rounds the kernel no longer holds are dropped; a choice not made in time
//!    is made (Blackjack stands, Sprint plays the safest card); every round whose seed has
//!    arrived takes its step, and a decided round's return goes to the kernel as
//!    `TableInput::HouseSettle`.
//! 2. [`Houses::prepare`] for each `HouseBet` (the node hands the kernel the `TxBody::HouseBet`
//!    it returns, signed as the bet was), and [`Houses::act`] for each `HouseAct`.
//! 3. The node applies the block to the kernel, then calls [`Houses::after`] with what the kernel
//!    refused and the kernel's effects: a bet it held opens its round, waiting for the seed of
//!    the view after the bet's block; a settlement it carried out goes into the account's leaf.
//!
//! Money never passes through here: the kernel holds the stake and the cover, refuses a return
//! over them, and takes the fee.

use crate::codec::{Reader, Writer};
use crate::games::{Bet, SPRINT};
use crate::round::{self, Move, Play, Settled, Stepped};
use crate::{blackjack::Hand, frac::Ratio};
use mine_kernel::{AccountId, Effect, GameId, Item, State as Kernel, TableInput, TxBody};
use mine_table::{Ctx, SeedId};
use std::collections::{BTreeMap, BTreeSet};

/// How long a player has to choose, in milliseconds of block time: 10 s.
pub const DECIDE_MS: u64 = 10_000;

/// How many settled rounds an account's record keeps, newest first.
pub const RECENT: usize = 8;

/// A player's house bet: the call (`docs/build/HOUSE-API.md`, "Calls").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseBet {
    /// The table.
    pub game: GameId,
    /// The bets, 1 to 16; one at Blackjack and Sprint, of kind 0.
    pub bets: Vec<Bet>,
}

/// A player's choice in an open round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseAct {
    /// The round.
    pub round: u64,
    /// The round's step the choice is for: a choice sent twice, or late, is refused.
    pub step: u32,
    /// Blackjack: 0 stand, 1 hit. Sprint: the card, 1 to 8.
    pub action: u8,
}

/// Where an open round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// It waits for the seed of `target` to take `next`.
    Seed {
        /// The view whose seed draws the step.
        target: SeedId,
        /// What the step resolves.
        next: Move,
    },
    /// The player is to choose by `until` (block time).
    Choose {
        /// The deadline.
        until: u64,
    },
    /// Its return was handed to the kernel in this block.
    Settling,
    /// The kernel refused its return: it is returned whole in the next block.
    Broken,
}

/// An open round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// Its number, the kernel's too.
    pub id: u64,
    /// Who bet.
    pub account: AccountId,
    /// The table.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// All the bets' stakes.
    pub stake: u128,
    /// The bank's cover.
    pub cover: u128,
    /// The steps taken.
    pub step: u32,
    /// Where it stands.
    pub stage: Stage,
    /// Its play between steps.
    pub play: Play,
    /// The height of its bet's block.
    pub height: u64,
    /// What it drew and returns, once decided and until the kernel has paid it.
    pub settled: Option<Settled>,
}

/// A settled round, as an account's record keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The round.
    pub id: u64,
    /// The table.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// What each bet returned, before the fee.
    pub returns: Vec<u128>,
    /// What was drawn.
    pub outcome: Vec<u8>,
    /// The fee paid to stakers.
    pub fee: u128,
    /// What zero edge saved: the reference cost less the fee. Below zero on a round whose fee is
    /// more than a conventional casino's edge would have taken.
    pub saved: i128,
    /// The height it settled at.
    pub height: u64,
}

/// An account's totals at one table: its house leaf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Rounds settled.
    pub rounds: u64,
    /// All staked.
    pub staked: u128,
    /// All returned, before the fee.
    pub returned: u128,
    /// All the fees paid.
    pub fees: u128,
    /// All saved, the fee netted.
    pub saved: i128,
}

/// A bet prepared in this block, waiting for the kernel's word.
#[derive(Clone, Debug)]
struct Prepared {
    item: usize,
    round: Round,
}

/// What the house layer did in a block, for the gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HouseEvent {
    /// A round's bet was held.
    Opened {
        /// The round.
        round: u64,
    },
    /// A round's step was drawn and the player is to choose.
    Choose {
        /// The round.
        round: u64,
    },
    /// A round settled.
    Settled {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
        /// What it returned before the fee.
        returned: u128,
        /// The fee.
        fee: u128,
    },
    /// A round went back whole.
    Returned {
        /// The round.
        round: u64,
    },
}

/// The house layer's whole state.
#[derive(Clone, Debug, Default)]
pub struct Houses {
    rounds: BTreeMap<u64, Round>,
    totals: BTreeMap<(AccountId, GameId), Totals>,
    recent: BTreeMap<AccountId, Vec<Record>>,
    next_round: u64,
    prepared: Vec<Prepared>,
    settling: Vec<(usize, u64)>,
    dirty: BTreeSet<Vec<u8>>,
    /// The events of the block being run.
    pub events: Vec<HouseEvent>,
}

/// The key of an open round's leaf.
pub fn round_key(id: u64) -> Vec<u8> {
    let mut k = vec![b'r'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of an account's totals at a table.
pub fn totals_key(account: &AccountId, game: GameId) -> Vec<u8> {
    let mut k = vec![b'a'];
    k.extend_from_slice(&account.0);
    k.extend_from_slice(&game.0.to_be_bytes());
    k
}

/// The key of an account's recent settled rounds.
pub fn recent_key(account: &AccountId) -> Vec<u8> {
    let mut k = vec![b'l'];
    k.extend_from_slice(&account.0);
    k
}

const GLOBALS: &[u8] = b"g";

impl Houses {
    /// A chain with no round.
    pub fn new() -> Houses {
        let mut h = Houses::default();
        h.dirty.insert(GLOBALS.to_vec());
        h
    }

    /// An open round.
    pub fn round(&self, id: u64) -> Option<&Round> {
        self.rounds.get(&id)
    }

    /// Every open round.
    pub fn rounds(&self) -> impl Iterator<Item = &Round> {
        self.rounds.values()
    }

    /// An account's totals at a table.
    pub fn totals(&self, account: &AccountId, game: GameId) -> Totals {
        self.totals
            .get(&(*account, game))
            .copied()
            .unwrap_or_default()
    }

    /// An account's recent settled rounds, newest first.
    pub fn recent(&self, account: &AccountId) -> &[Record] {
        self.recent.get(account).map_or(&[], |v| v.as_slice())
    }

    /// The keys of the leaves that changed since the last call.
    pub fn take_dirty(&mut self) -> BTreeSet<Vec<u8>> {
        std::mem::take(&mut self.dirty)
    }

    /// Every leaf's key.
    pub fn leaf_keys(&self) -> Vec<Vec<u8>> {
        let mut keys = vec![GLOBALS.to_vec()];
        keys.extend(self.rounds.keys().map(|id| round_key(*id)));
        keys.extend(self.totals.keys().map(|(a, g)| totals_key(a, *g)));
        keys.extend(self.recent.keys().map(recent_key));
        keys
    }

    /// A leaf's bytes, or none.
    pub fn leaf(&self, key: &[u8]) -> Option<Vec<u8>> {
        match key.split_first()? {
            (b'g', []) => {
                let mut w = Writer::default();
                w.u64(self.next_round);
                Some(w.0)
            }
            (b'r', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.rounds.get(&id).map(encode_round)
            }
            (b'a', rest) if rest.len() == 36 => {
                let account = AccountId(rest[..32].try_into().ok()?);
                let game = GameId(u32::from_be_bytes(rest[32..].try_into().ok()?));
                self.totals.get(&(account, game)).map(encode_totals)
            }
            (b'l', rest) => {
                let account = AccountId(rest.try_into().ok()?);
                self.recent.get(&account).map(|r| encode_records(r))
            }
            _ => None,
        }
    }

    /// Step 1 of a block.
    pub fn begin(&mut self, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        self.events.clear();
        self.prepared.clear();
        self.settling.clear();
        self.next_round = self.next_round.max(kernel.house.next_round);
        self.dirty.insert(GLOBALS.to_vec());
        let ids: Vec<u64> = self.rounds.keys().copied().collect();
        for id in ids {
            // The kernel returned it (a gap, or open past its limit).
            if !kernel.house_rounds.contains_key(&id) {
                self.rounds.remove(&id);
                self.dirty.insert(round_key(id));
                self.events.push(HouseEvent::Returned { round: id });
                continue;
            }
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            match r.stage {
                Stage::Broken => {
                    items.push(Item::Table(TableInput::HouseReturn { round: id }));
                    r.stage = Stage::Settling;
                    r.settled = None;
                    self.settling.push((items.len() - 1, id));
                    self.dirty.insert(round_key(id));
                    continue;
                }
                Stage::Choose { until } if ctx.time_ms >= until => {
                    let next = match (&r.play, r.game) {
                        (Play::Floor(floor), SPRINT) => {
                            Move::Card(crate::games::sprint_default(*floor))
                        }
                        _ => Move::Stand,
                    };
                    r.step += 1;
                    r.stage = Stage::Seed {
                        target: ctx.next,
                        next,
                    };
                    self.dirty.insert(round_key(id));
                }
                _ => {}
            }
            let Stage::Seed { target, next } = r.stage else {
                continue;
            };
            let Some(seed) = ctx.seeds.get(&target).copied() else {
                continue;
            };
            self.dirty.insert(round_key(id));
            match round::step(r.game, r.id, &r.bets, &r.play, next, &seed) {
                Some(Stepped::Choose(play)) => {
                    r.play = play;
                    r.stage = Stage::Choose {
                        until: ctx.time_ms + DECIDE_MS,
                    };
                    self.events.push(HouseEvent::Choose { round: id });
                }
                Some(Stepped::Then(play, next)) => {
                    r.play = play;
                    r.step += 1;
                    r.stage = Stage::Seed {
                        target: ctx.next,
                        next,
                    };
                }
                Some(Stepped::Done(settled)) => {
                    items.push(Item::Table(TableInput::HouseSettle {
                        round: id,
                        returned: settled.returned(),
                    }));
                    self.settling.push((items.len() - 1, id));
                    r.settled = Some(settled);
                    r.stage = Stage::Settling;
                }
                // Unreachable for a round this layer opened; returned whole if it ever is.
                None => r.stage = Stage::Broken,
            }
        }
    }

    /// A player's bet: checked, its cover worked out and a number given. The node hands the
    /// kernel the body, signed as the bet was, and says which item it is with [`Houses::placed`].
    pub fn prepare(&mut self, call: &HouseBet) -> Result<TxBody, &'static str> {
        let (stake, cover) = round::cover(call.game, &call.bets)?;
        Ok(TxBody::HouseBet {
            round: self.next_round,
            game: call.game,
            stake,
            cover,
        })
    }

    /// The bet [`Houses::prepare`] made is item `item` of the block, by `account`.
    pub fn placed(
        &mut self,
        item: usize,
        account: AccountId,
        call: &HouseBet,
        body: &TxBody,
        ctx: &Ctx,
    ) {
        let TxBody::HouseBet {
            round,
            stake,
            cover,
            ..
        } = *body
        else {
            return;
        };
        self.next_round = round + 1;
        self.prepared.push(Prepared {
            item,
            round: Round {
                id: round,
                account,
                game: call.game,
                bets: call.bets.clone(),
                stake,
                cover,
                step: 0,
                stage: Stage::Seed {
                    target: ctx.next,
                    next: Move::Open,
                },
                play: Play::Fresh,
                height: ctx.height,
                settled: None,
            },
        });
    }

    /// A player's choice. It moves no money.
    pub fn act(
        &mut self,
        signer: &AccountId,
        call: &HouseAct,
        ctx: &Ctx,
    ) -> Result<(), &'static str> {
        let r = self
            .rounds
            .get_mut(&call.round)
            .ok_or("house/no-such-round")?;
        if r.account != *signer {
            return Err("house/not-your-round");
        }
        if !matches!(r.stage, Stage::Choose { .. }) || call.step != r.step {
            return Err("house/not-now");
        }
        let next = round::move_of(r.game, call.action).ok_or("house/bad-action")?;
        let fits = match (&r.play, next) {
            (Play::Hand(hand), Move::Hit) => hand.may_hit(),
            (Play::Hand(_), Move::Stand) => true,
            (Play::Floor(floor), Move::Card(c)) => crate::games::sprint_playable(*floor, c),
            _ => false,
        };
        if !fits {
            return Err("house/bad-action");
        }
        r.step += 1;
        r.stage = Stage::Seed {
            target: ctx.next,
            next,
        };
        self.dirty.insert(round_key(call.round));
        Ok(())
    }

    /// Step 3 of a block: the kernel's word.
    pub fn after(&mut self, refused: &BTreeSet<usize>, effects: &[Effect], height: u64) {
        for p in std::mem::take(&mut self.prepared) {
            if refused.contains(&p.item) {
                continue;
            }
            let id = p.round.id;
            self.dirty.insert(round_key(id));
            self.events.push(HouseEvent::Opened { round: id });
            self.rounds.insert(id, p.round);
        }
        for (item, id) in std::mem::take(&mut self.settling) {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            if refused.contains(&item) {
                r.stage = Stage::Broken;
                continue;
            }
            let r = self.rounds.remove(&id).expect("just seen");
            self.dirty.insert(round_key(id));
            let Some(settled) = r.settled else {
                self.events.push(HouseEvent::Returned { round: id });
                continue;
            };
            let fee = effects
                .iter()
                .find_map(|e| match e {
                    Effect::HouseSettled { round, fee, .. } if *round == id => Some(*fee),
                    _ => None,
                })
                .unwrap_or(0);
            let returned = settled.returned();
            let saved = settled.reference as i128 - fee as i128;
            let t = self.totals.entry((r.account, r.game)).or_default();
            t.rounds += 1;
            t.staked += r.stake;
            t.returned += returned;
            t.fees += fee;
            t.saved += saved;
            self.dirty.insert(totals_key(&r.account, r.game));
            let list = self.recent.entry(r.account).or_default();
            list.insert(
                0,
                Record {
                    id,
                    game: r.game,
                    bets: r.bets,
                    returns: settled.returns,
                    outcome: settled.outcome,
                    fee,
                    saved,
                    height,
                },
            );
            list.truncate(RECENT);
            self.dirty.insert(recent_key(&r.account));
            self.events.push(HouseEvent::Settled {
                round: id,
                account: r.account,
                returned,
                fee,
            });
        }
    }

    /// The whole state as bytes, for a snapshot.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.next_round);
        w.u32(self.rounds.len() as u32);
        for r in self.rounds.values() {
            w.bytes(&encode_round(r));
        }
        w.u32(self.totals.len() as u32);
        for ((a, g), t) in &self.totals {
            w.fixed(&a.0);
            w.u32(g.0);
            w.fixed(&encode_totals(t));
        }
        w.u32(self.recent.len() as u32);
        for (a, list) in &self.recent {
            w.fixed(&a.0);
            w.bytes(&encode_records(list));
        }
        w.0
    }

    /// The state [`Houses::encode`] wrote.
    pub fn decode(bytes: &[u8]) -> Option<Houses> {
        let mut r = Reader::new(bytes);
        let mut h = Houses::new();
        h.next_round = r.u64()?;
        for _ in 0..r.count(4)? {
            let round = decode_round(r.bytes()?)?;
            h.rounds.insert(round.id, round);
        }
        for _ in 0..r.count(36)? {
            let a = AccountId(r.arr()?);
            let g = GameId(r.u32()?);
            h.totals.insert((a, g), read_totals(&mut r)?);
        }
        for _ in 0..r.count(36)? {
            let a = AccountId(r.arr()?);
            h.recent.insert(a, decode_records(r.bytes()?)?);
        }
        r.done().then_some(h)
    }
}

fn write_bets(w: &mut Writer, bets: &[Bet]) {
    w.u32(bets.len() as u32);
    for b in bets {
        w.u64(b.kind);
        w.u128(b.amount);
    }
}

fn read_bets(r: &mut Reader) -> Option<Vec<Bet>> {
    let mut out = Vec::new();
    for _ in 0..r.count(24)? {
        out.push(Bet {
            kind: r.u64()?,
            amount: r.u128()?,
        });
    }
    Some(out)
}

fn write_move(w: &mut Writer, m: Move) {
    match m {
        Move::Open => w.u8(0),
        Move::Hit => w.u8(1),
        Move::Stand => w.u8(2),
        Move::Card(c) => {
            w.u8(3);
            w.u8(c);
        }
    }
}

fn read_move(r: &mut Reader) -> Option<Move> {
    Some(match r.u8()? {
        0 => Move::Open,
        1 => Move::Hit,
        2 => Move::Stand,
        3 => Move::Card(r.u8()?),
        _ => return None,
    })
}

/// An open round's leaf (`docs/build/HOUSE-API.md`, "Read paths").
pub fn encode_round(r: &Round) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(r.id);
    w.fixed(&r.account.0);
    w.u32(r.game.0);
    write_bets(&mut w, &r.bets);
    w.u128(r.stake);
    w.u128(r.cover);
    w.u32(r.step);
    w.u64(r.height);
    match r.stage {
        Stage::Seed { target, next } => {
            w.u8(0);
            w.u64(target.term);
            w.u64(target.view);
            write_move(&mut w, next);
        }
        Stage::Choose { until } => {
            w.u8(1);
            w.u64(until);
        }
        Stage::Settling => w.u8(2),
        Stage::Broken => w.u8(3),
    }
    match &r.play {
        Play::Fresh => w.u8(0),
        Play::Floor(f) => {
            w.u8(1);
            w.u8(*f);
        }
        Play::Hand(h) => {
            w.u8(2);
            w.bytes(&h.cards);
            w.u8(h.up);
            w.u128(h.ride.num);
            w.u128(h.ride.den);
        }
    }
    match &r.settled {
        None => w.u8(0),
        Some(s) => {
            w.u8(1);
            w.bytes(&s.outcome);
            w.u32(s.returns.len() as u32);
            for x in &s.returns {
                w.u128(*x);
            }
            w.u128(s.reference);
        }
    }
    w.0
}

/// A round from its leaf.
pub fn decode_round(bytes: &[u8]) -> Option<Round> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let account = AccountId(r.arr()?);
    let game = GameId(r.u32()?);
    let bets = read_bets(&mut r)?;
    let (stake, cover, step, height) = (r.u128()?, r.u128()?, r.u32()?, r.u64()?);
    let stage = match r.u8()? {
        0 => Stage::Seed {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
            next: read_move(&mut r)?,
        },
        1 => Stage::Choose { until: r.u64()? },
        2 => Stage::Settling,
        3 => Stage::Broken,
        _ => return None,
    };
    let play = match r.u8()? {
        0 => Play::Fresh,
        1 => Play::Floor(r.u8()?),
        2 => {
            let cards = r.bytes()?.to_vec();
            let up = r.u8()?;
            let (num, den) = (r.u128()?, r.u128()?);
            if den == 0 {
                return None;
            }
            Play::Hand(Hand {
                cards,
                up,
                ride: Ratio { num, den },
            })
        }
        _ => return None,
    };
    let settled = match r.u8()? {
        0 => None,
        1 => {
            let outcome = r.bytes()?.to_vec();
            let mut returns = Vec::new();
            for _ in 0..r.count(16)? {
                returns.push(r.u128()?);
            }
            Some(Settled {
                outcome,
                returns,
                reference: r.u128()?,
            })
        }
        _ => return None,
    };
    r.done().then_some(Round {
        id,
        account,
        game,
        bets,
        stake,
        cover,
        step,
        stage,
        play,
        height,
        settled,
    })
}

/// An account's totals at a table: rounds (8), staked, returned, fees (16 each), saved (16, signed).
pub fn encode_totals(t: &Totals) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(t.rounds);
    w.u128(t.staked);
    w.u128(t.returned);
    w.u128(t.fees);
    w.i128(t.saved);
    w.0
}

fn read_totals(r: &mut Reader) -> Option<Totals> {
    Some(Totals {
        rounds: r.u64()?,
        staked: r.u128()?,
        returned: r.u128()?,
        fees: r.u128()?,
        saved: r.i128()?,
    })
}

/// Totals from their leaf.
pub fn decode_totals(bytes: &[u8]) -> Option<Totals> {
    let mut r = Reader::new(bytes);
    let t = read_totals(&mut r)?;
    r.done().then_some(t)
}

/// An account's recent settled rounds' leaf.
pub fn encode_records(list: &[Record]) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(list.len() as u32);
    for x in list {
        w.u64(x.id);
        w.u32(x.game.0);
        write_bets(&mut w, &x.bets);
        w.u32(x.returns.len() as u32);
        for v in &x.returns {
            w.u128(*v);
        }
        w.bytes(&x.outcome);
        w.u128(x.fee);
        w.i128(x.saved);
        w.u64(x.height);
    }
    w.0
}

/// Recent settled rounds from their leaf.
pub fn decode_records(bytes: &[u8]) -> Option<Vec<Record>> {
    let mut r = Reader::new(bytes);
    let mut out = Vec::new();
    for _ in 0..r.count(8)? {
        let id = r.u64()?;
        let game = GameId(r.u32()?);
        let bets = read_bets(&mut r)?;
        let mut returns = Vec::new();
        for _ in 0..r.count(16)? {
            returns.push(r.u128()?);
        }
        out.push(Record {
            id,
            game,
            bets,
            returns,
            outcome: r.bytes()?.to_vec(),
            fee: r.u128()?,
            saved: r.i128()?,
            height: r.u64()?,
        });
    }
    r.done().then_some(out)
}
