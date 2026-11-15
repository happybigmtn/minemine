//! The casino layer's state and what it does in a block, beside the table layer's (`mine-table`)
//! and in the same order. It runs any game of its registry (`rules::Game`) the same way:
//!
//! 1. [`Houses::begin`]: rounds the kernel no longer holds are dropped; a shared round whose
//!    window has closed waits for its seed; every round whose seed has arrived draws its step from
//!    that seed alone, by its game's rules. A round that ends hands the kernel its return
//!    (`TableInput::HouseSettle`); one that goes on hands it the step (`TableInput::HouseStep`,
//!    C on what is now at risk) and waits for the player's choice; a round whose time for a
//!    choice ran out takes its game's timeout rule.
//! 2. [`Houses::prepare`] for each `HouseBet`: the book is checked and quoted (its worst case, and
//!    for a shared round what it returns on each outcome, from which the kernel works out the
//!    round's exposure over the books it accepts), and the node hands the kernel the
//!    `TxBody::HouseBet` it returns, signed as the bet was. [`Houses::act`] for a `HouseAct`: the
//!    choice is checked by the game's rules and waits for the seed of the view after its block;
//!    a choice that adds to the stake gives the node a `TableInput::HouseRaise` for the kernel.
//! 3. The node applies the block to the kernel, then calls [`Houses::after`] with what the kernel
//!    refused and the kernel's effects: an accepted book opens its round, an accepted step waits
//!    for a choice, a settlement goes into the account's leaf.
//!
//! Money never passes through here: the kernel holds the stake, refuses a return over the stake
//! and the frozen maximum profit, pays from house cash or the queue, and issues the EDGE.
//! Nothing here holds a future outcome: a round's leaf has only what it has shown.

use crate::codec::{Reader, Writer};
use crate::draw::Draws;
use crate::games::{self, Bet, Registry};
use crate::round::{self, Quote, Settled};
use crate::rules::{Sharing, Step, Timeout};
use mine_kernel::{AccountId, Effect, GameId, Item, State as Kernel, TableInput, TxBody};
use mine_table::{Ctx, SeedId};
use std::collections::{BTreeMap, BTreeSet};

/// How many settled rounds an account's record keeps, newest first.
pub const RECENT: usize = 8;

/// A player's book: the call (`docs/build/HOUSE-API.md`, "Calls").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseBet {
    /// The game.
    pub game: GameId,
    /// The bets, 1 to `games::MOST_BETS`, no id twice.
    pub bets: Vec<Bet>,
}

/// A player's choice in an open round: what its game's rules take at a step (a hit, a roll, a
/// cash-out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HouseAct {
    /// The round.
    pub round: u64,
    /// The round's step the choice is for: the steps it has drawn so far.
    pub step: u32,
    /// The choice.
    pub action: u8,
}

/// Where an open round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// It waits for the seed of `target` to draw its next step.
    Seed {
        /// The view whose seed draws the step.
        target: SeedId,
    },
    /// It waits for the player's choice until `deadline_ms`, then takes its game's timeout rule.
    Choose {
        /// The block time from which its timeout rule applies; `u64::MAX` for none.
        deadline_ms: u64,
    },
    /// A book of a shared round: it waits for its round's draw.
    Joining,
    /// Its step was handed to the kernel in this block.
    Stepping,
    /// Its return was handed to the kernel in this block.
    Settling,
    /// The kernel refused its first step or its return: it is returned whole in the next block.
    Broken,
}

/// An open round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    /// Its number, the kernel's too.
    pub id: u64,
    /// Who bet.
    pub account: AccountId,
    /// The game.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// Its quote, as the kernel froze it.
    pub quote: Quote,
    /// Its stake now: the quote's, and every raise the kernel took.
    pub stake: u128,
    /// Where it stands.
    pub stage: Stage,
    /// The height of its bet's block.
    pub height: u64,
    /// The steps drawn so far.
    pub step: u32,
    /// Everything it has shown (`rules::Step::Open`).
    pub shown: Vec<u8>,
    /// The choice waiting for its step's seed.
    pub choice: Option<u8>,
    /// The shared round it is a book of.
    pub shared: Option<u64>,
    /// The id of the transaction that sent its book: what links a settled record to the book a
    /// device sent (CASINO-GRILL finding 5).
    pub tx: [u8; 32],
    /// What it drew and returns, once decided and until the kernel has paid it.
    pub settled: Option<Settled>,
}

/// Where a shared round stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joining {
    /// It takes books until a block at or after `until_ms`.
    Open {
        /// The block time its window closes at.
        until_ms: u64,
    },
    /// It takes no more books, and waits for the seed of `target`.
    Seed {
        /// The view whose seed draws it.
        target: SeedId,
    },
}

/// A round that many books join, everyone watching one outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    /// Its number: its first book's.
    pub id: u64,
    /// The game.
    pub game: GameId,
    /// Its books, by number.
    pub books: Vec<u64>,
    /// Its exposure as the kernel holds it, worked out from the books the kernel accepted: it
    /// never shrinks while books join.
    pub exposure: u128,
    /// Where it stands.
    pub stage: Joining,
}

/// A settled round, as an account's record keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The round.
    pub id: u64,
    /// The id of the transaction that sent its book.
    pub tx: [u8; 32],
    /// The game.
    pub game: GameId,
    /// The bets.
    pub bets: Vec<Bet>,
    /// What each bet returned, the stake included.
    pub returns: Vec<u128>,
    /// What was drawn (`round::Settled::outcome`).
    pub outcome: Vec<u8>,
    /// The EDGE it earned, whole units.
    pub edge: u128,
    /// Of its profit, what was paid at once.
    pub paid: u128,
    /// Of its profit, what waits in the queue.
    pub queued: u128,
    /// The height it settled at.
    pub height: u64,
}

/// An account's totals at one game: its casino leaf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Rounds settled.
    pub rounds: u64,
    /// All staked.
    pub staked: u128,
    /// All returned, the stake included, paid or queued.
    pub returned: u128,
    /// All the EDGE earned, whole units.
    pub edge: u128,
}

/// A bet prepared in this block, waiting for the kernel's word.
#[derive(Clone, Debug)]
struct Prepared {
    item: usize,
    round: Round,
    until_ms: u64,
}

/// A raise sent in this block, waiting for the kernel's word.
#[derive(Clone, Copy, Debug)]
struct Raising {
    item: usize,
    round: u64,
    amount: u128,
    deadline_ms: u64,
}

/// What the casino layer did in a block, for the gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HouseEvent {
    /// A book was accepted and its round opened.
    Opened {
        /// The round.
        round: u64,
    },
    /// A step of a round was drawn, and it waits for a choice.
    Stepped {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
    },
    /// A round settled.
    Settled {
        /// The round.
        round: u64,
        /// Its account.
        account: AccountId,
        /// What it returned, the stake included.
        returned: u128,
        /// The EDGE it earned.
        edge: u128,
        /// Of its profit, what waits in the queue.
        queued: u128,
    },
    /// A round went back whole.
    Returned {
        /// The round.
        round: u64,
    },
}

/// The casino layer's whole state.
#[derive(Clone, Debug)]
pub struct Houses {
    registry: Registry,
    rounds: BTreeMap<u64, Round>,
    shared: BTreeMap<u64, Shared>,
    totals: BTreeMap<(AccountId, GameId), Totals>,
    recent: BTreeMap<AccountId, Vec<Record>>,
    next_round: u64,
    prepared: Vec<Prepared>,
    raising: Vec<Raising>,
    stepping: Vec<(usize, u64)>,
    settling: Vec<(usize, u64)>,
    dirty: BTreeSet<Vec<u8>>,
    /// The events of the block being run.
    pub events: Vec<HouseEvent>,
}

impl Default for Houses {
    fn default() -> Houses {
        Houses::with(games::REGISTRY)
    }
}

/// The key of an open round's leaf.
pub fn round_key(id: u64) -> Vec<u8> {
    let mut k = vec![b'r'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of an open shared round's leaf.
pub fn shared_key(id: u64) -> Vec<u8> {
    let mut k = vec![b's'];
    k.extend_from_slice(&id.to_be_bytes());
    k
}

/// The key of an account's totals at a game.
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
    /// A chain with no round, playing this build's games.
    pub fn new() -> Houses {
        Houses::default()
    }

    /// A chain with no round, playing the games of `registry`.
    pub fn with(registry: Registry) -> Houses {
        let mut dirty = BTreeSet::new();
        dirty.insert(GLOBALS.to_vec());
        Houses {
            registry,
            rounds: BTreeMap::new(),
            shared: BTreeMap::new(),
            totals: BTreeMap::new(),
            recent: BTreeMap::new(),
            next_round: 0,
            prepared: Vec::new(),
            raising: Vec::new(),
            stepping: Vec::new(),
            settling: Vec::new(),
            dirty,
            events: Vec::new(),
        }
    }

    /// An open round.
    pub fn round(&self, id: u64) -> Option<&Round> {
        self.rounds.get(&id)
    }

    /// Every open round.
    pub fn rounds(&self) -> impl Iterator<Item = &Round> {
        self.rounds.values()
    }

    /// An open shared round.
    pub fn shared(&self, id: u64) -> Option<&Shared> {
        self.shared.get(&id)
    }

    /// An account's totals at a game.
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
        keys.extend(self.shared.keys().map(|id| shared_key(*id)));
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
            (b's', rest) => {
                let id = u64::from_be_bytes(rest.try_into().ok()?);
                self.shared.get(&id).map(encode_shared)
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

    fn drop_from_shared(&mut self, sid: u64, id: u64) {
        if let Some(sh) = self.shared.get_mut(&sid) {
            sh.books.retain(|b| *b != id);
            self.dirty.insert(shared_key(sid));
            if sh.books.is_empty() {
                self.shared.remove(&sid);
            }
        }
    }

    /// Step 1 of a block.
    pub fn begin(&mut self, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        self.events.clear();
        self.prepared.clear();
        self.raising.clear();
        self.stepping.clear();
        self.settling.clear();
        self.next_round = self.next_round.max(kernel.house.next_round);
        self.dirty.insert(GLOBALS.to_vec());
        // The kernel returned it (a gap, or open past its limit with no outcome).
        let gone: Vec<u64> = self
            .rounds
            .keys()
            .copied()
            .filter(|id| !kernel.house_rounds.contains_key(id))
            .collect();
        for id in gone {
            if let Some(r) = self.rounds.remove(&id) {
                if let Some(sid) = r.shared {
                    self.drop_from_shared(sid, id);
                }
            }
            self.dirty.insert(round_key(id));
            self.events.push(HouseEvent::Returned { round: id });
        }
        self.begin_shared(ctx, items);
        let ids: Vec<u64> = self.rounds.keys().copied().collect();
        for id in ids {
            self.begin_round(id, kernel, ctx, items);
        }
    }

    /// Shared rounds: a window that has closed waits for the seed of the view after this block;
    /// a round whose seed has come draws its one outcome, and every book settles on it, the
    /// books that lose first.
    fn begin_shared(&mut self, ctx: &Ctx, items: &mut Vec<Item>) {
        let ids: Vec<u64> = self.shared.keys().copied().collect();
        for sid in ids {
            let Some(sh) = self.shared.get_mut(&sid) else {
                continue;
            };
            match sh.stage {
                Joining::Open { until_ms } if ctx.time_ms >= until_ms => {
                    sh.stage = Joining::Seed { target: ctx.next };
                    self.dirty.insert(shared_key(sid));
                }
                Joining::Seed { target } => {
                    let Some(seed) = ctx.seeds.get(&target).copied() else {
                        continue;
                    };
                    let sh = self.shared.remove(&sid).expect("just seen");
                    self.dirty.insert(shared_key(sid));
                    let Some(g) = self.registry.get(sh.game) else {
                        continue;
                    };
                    let outcome = g.draw(&mut Draws::new(seed, sid, 0));
                    let mut order: Vec<(i128, u64, Option<Settled>)> = sh
                        .books
                        .iter()
                        .filter_map(|id| {
                            let r = self.rounds.get(id)?;
                            let settled = round::settle_by(g, &r.bets, &outcome);
                            let net = settled
                                .as_ref()
                                .map_or(i128::MIN, |s| s.returned() as i128 - r.stake as i128);
                            Some((net, *id, settled))
                        })
                        .collect();
                    order.sort_by_key(|(net, id, _)| (*net, *id));
                    for (_, id, settled) in order {
                        let Some(r) = self.rounds.get_mut(&id) else {
                            continue;
                        };
                        self.dirty.insert(round_key(id));
                        r.shared = Some(sid);
                        match settled {
                            Some(s) => {
                                items.push(Item::Table(TableInput::HouseSettle {
                                    round: id,
                                    returned: s.returned(),
                                }));
                                self.settling.push((items.len() - 1, id));
                                r.settled = Some(s);
                                r.stage = Stage::Settling;
                            }
                            // Unreachable for a book this layer took; returned whole if it is.
                            None => r.stage = Stage::Broken,
                        }
                    }
                }
                Joining::Open { .. } => {}
            }
        }
    }

    fn begin_round(&mut self, id: u64, kernel: &Kernel, ctx: &Ctx, items: &mut Vec<Item>) {
        let registry = self.registry;
        let Some(r) = self.rounds.get_mut(&id) else {
            return;
        };
        let Some(g) = registry.get(r.game) else {
            return;
        };
        match r.stage {
            Stage::Broken => {
                self.dirty.insert(round_key(id));
                let Some(k) = kernel.house_rounds.get(&id) else {
                    return;
                };
                let most = k.stake.saturating_add(k.max_profit);
                match r.settled.take() {
                    // Its outcome exists and the kernel refused a return past what the book may
                    // return: it settles at that most (CASINO-GRILL review). A decided round
                    // settles again however it was refused, since the kernel never gives one
                    // back.
                    Some(s) if s.returned() > most || k.decided => {
                        let s = s.held_to(most);
                        items.push(Item::Table(TableInput::HouseSettle {
                            round: id,
                            returned: s.returned(),
                        }));
                        self.settling.push((items.len() - 1, id));
                        r.settled = Some(s);
                        r.stage = Stage::Settling;
                    }
                    // A decided round whose step the kernel refused goes on from what it has
                    // shown: the player chooses, or its game's timeout rule does.
                    None if k.decided => {
                        r.stage = Stage::Choose {
                            deadline_ms: deadline(ctx.time_ms, g.decision_ms()),
                        };
                    }
                    // Nothing of it is decided in the kernel: it goes back whole.
                    _ => {
                        items.push(Item::Table(TableInput::HouseReturn { round: id }));
                        self.settling.push((items.len() - 1, id));
                        r.stage = Stage::Settling;
                    }
                }
            }
            Stage::Seed { target } => {
                let Some(seed) = ctx.seeds.get(&target).copied() else {
                    return;
                };
                self.dirty.insert(round_key(id));
                let stake = kernel.house_rounds.get(&id).map_or(r.stake, |k| k.stake);
                let mut draws = Draws::new(seed, id, r.step);
                let step = match r.choice {
                    None if r.step == 0 => round::open_by(g, id, &r.bets, &seed),
                    Some(choice) => g.act(&r.bets, stake, &r.shown, choice, &mut draws),
                    None => None,
                };
                r.choice = None;
                match step {
                    Some(Step::Done { outcome, returns }) => {
                        let settled = Settled { outcome, returns };
                        items.push(Item::Table(TableInput::HouseSettle {
                            round: id,
                            returned: settled.returned(),
                        }));
                        self.settling.push((items.len() - 1, id));
                        r.settled = Some(settled);
                        r.stage = Stage::Settling;
                    }
                    Some(Step::Open { shown, charges }) => {
                        let (cost, cost_frac) = round::cost_of(&charges).unwrap_or((0, 0));
                        items.push(Item::Table(TableInput::HouseStep {
                            round: id,
                            cost,
                            cost_frac,
                        }));
                        self.stepping.push((items.len() - 1, id));
                        r.shown = shown;
                        r.step += 1;
                        r.stage = Stage::Stepping;
                    }
                    // A first step that cannot be drawn goes back whole; a later choice that
                    // cannot be carried out is dropped, and the round waits for another.
                    None if r.step == 0 => r.stage = Stage::Broken,
                    None => {
                        r.stage = Stage::Choose {
                            deadline_ms: deadline(ctx.time_ms, g.decision_ms()),
                        }
                    }
                }
            }
            Stage::Choose { deadline_ms } if ctx.time_ms >= deadline_ms => {
                // The game's timeout rule: a choice made for the player, drawn like any other.
                if let Timeout::Choose(c) = g.timeout(&r.bets, &r.shown) {
                    if g.raise(&r.bets, r.stake, &r.shown, c) == Ok(0) {
                        r.choice = Some(c);
                        r.stage = Stage::Seed { target: ctx.next };
                        self.dirty.insert(round_key(id));
                    }
                }
            }
            Stage::Choose { .. } | Stage::Joining | Stage::Stepping | Stage::Settling => {}
        }
    }

    /// A player's book: checked and quoted, its worst case and, at a shared game, what it
    /// returns on each outcome of the draw. The node hands the kernel the body, signed as the bet was, and says
    /// which item it is with [`Houses::placed`].
    pub fn prepare(&mut self, call: &HouseBet) -> Result<TxBody, &'static str> {
        let g = round::rules(&self.registry, call.game)?;
        let q = round::quote_by(g, &call.bets)?;
        // A book of a shared round brings what it returns on each outcome; the kernel works the
        // round's exposure out from the books it accepts, so a book this block prepares that
        // the kernel then refuses never counts (CASINO-GRILL finding 6).
        let (shared, returns) = match g.sharing() {
            Sharing::Alone => (None, Vec::new()),
            Sharing::Shared { .. } => (
                Some(self.joining(call.game)),
                round::returns_on(g, &call.bets).ok_or("house/stake")?,
            ),
        };
        Ok(TxBody::HouseBet {
            round: self.next_round,
            game: call.game,
            stake: q.stake,
            most_stake: q.most_stake,
            max_profit: q.max_profit,
            cost: q.cost,
            cost_frac: q.cost_frac,
            long: q.long,
            shared,
            returns,
        })
    }

    /// The shared round of a game that takes books now: one still in its window, one a book of
    /// this block opened, or a new one under the next book's number.
    fn joining(&self, game: GameId) -> u64 {
        self.shared
            .values()
            .find(|s| s.game == game && matches!(s.stage, Joining::Open { .. }))
            .map(|s| s.id)
            .or_else(|| {
                self.prepared.iter().find_map(|p| {
                    p.round
                        .shared
                        .filter(|sid| p.round.game == game && !self.shared.contains_key(sid))
                })
            })
            .unwrap_or(self.next_round)
    }

    /// The book [`Houses::prepare`] made is item `item` of the block, by `account`, sent by the
    /// transaction whose id is `tx`.
    pub fn placed(
        &mut self,
        item: usize,
        account: AccountId,
        tx: [u8; 32],
        call: &HouseBet,
        body: &TxBody,
        ctx: &Ctx,
    ) {
        let TxBody::HouseBet {
            round,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            shared,
            ..
        } = *body
        else {
            return;
        };
        self.next_round = round + 1;
        let window = match self.registry.get(call.game).map(|g| g.sharing()) {
            Some(Sharing::Shared { window_ms }) => window_ms,
            _ => 0,
        };
        self.prepared.push(Prepared {
            item,
            until_ms: ctx.time_ms.saturating_add(window),
            round: Round {
                id: round,
                account,
                game: call.game,
                bets: call.bets.clone(),
                quote: Quote {
                    stake,
                    most_stake,
                    max_profit,
                    cost,
                    cost_frac,
                    long,
                },
                stake,
                stage: match shared {
                    None => Stage::Seed { target: ctx.next },
                    Some(_) => Stage::Joining,
                },
                height: ctx.height,
                step: 0,
                shown: Vec::new(),
                choice: None,
                shared,
                tx,
                settled: None,
            },
        });
    }

    /// A player's choice in its open round, for the step the round waits at: checked by the
    /// game's rules now, drawn from the seed of the view after this block. A choice that adds to
    /// the stake returns the `TableInput::HouseRaise` the node hands the kernel and names with
    /// [`Houses::raised`].
    pub fn act(
        &mut self,
        signer: &AccountId,
        call: &HouseAct,
        ctx: &Ctx,
    ) -> Result<Option<TableInput>, &'static str> {
        let registry = self.registry;
        let r = self
            .rounds
            .get_mut(&call.round)
            .ok_or("house/no-such-round")?;
        if r.account != *signer {
            return Err("house/not-your-round");
        }
        let Stage::Choose { deadline_ms } = r.stage else {
            return Err("house/not-now");
        };
        if call.step != r.step {
            return Err("house/not-now");
        }
        let g = round::rules(&registry, r.game)?;
        let amount = g.raise(&r.bets, r.stake, &r.shown, call.action)?;
        r.choice = Some(call.action);
        r.stage = Stage::Seed { target: ctx.next };
        self.dirty.insert(round_key(call.round));
        if amount == 0 {
            return Ok(None);
        }
        self.raising.push(Raising {
            item: usize::MAX,
            round: call.round,
            amount,
            deadline_ms,
        });
        Ok(Some(TableInput::HouseRaise {
            round: call.round,
            amount,
        }))
    }

    /// The raise [`Houses::act`] made is item `item` of the block.
    pub fn raised(&mut self, item: usize, round: u64) {
        if let Some(r) = self
            .raising
            .iter_mut()
            .rev()
            .find(|r| r.round == round && r.item == usize::MAX)
        {
            r.item = item;
        }
    }

    /// Step 3 of a block: the kernel's word, and the kernel itself after the block.
    pub fn after(
        &mut self,
        kernel: &Kernel,
        refused: &BTreeSet<usize>,
        effects: &[Effect],
        height: u64,
        time_ms: u64,
    ) {
        let registry = self.registry;
        for p in std::mem::take(&mut self.prepared) {
            if refused.contains(&p.item) {
                continue;
            }
            let id = p.round.id;
            self.dirty.insert(round_key(id));
            self.events.push(HouseEvent::Opened { round: id });
            if let Some(sid) = p.round.shared {
                let sh = self.shared.entry(sid).or_insert_with(|| Shared {
                    id: sid,
                    game: p.round.game,
                    books: Vec::new(),
                    exposure: 0,
                    stage: Joining::Open {
                        until_ms: p.until_ms,
                    },
                });
                sh.books.push(id);
                self.dirty.insert(shared_key(sid));
            }
            self.rounds.insert(id, p.round);
        }
        // A shared round's exposure is the kernel's, which counts only the books it accepted;
        // it is the exposure of this layer's books as they joined, or the two layers drifted.
        for sh in self.shared.values_mut() {
            let Some(k) = kernel.house_shared.get(&sh.id) else {
                continue;
            };
            debug_assert!(
                k.books as usize != sh.books.len()
                    || registry.get(sh.game).and_then(|g| {
                        let books: Vec<&[Bet]> = sh
                            .books
                            .iter()
                            .filter_map(|id| self.rounds.get(id).map(|r| r.bets.as_slice()))
                            .collect();
                        round::exposure(g, &books)
                    }) == Some(k.exposure),
                "shared round {}: the house layer's books are not the kernel's",
                sh.id
            );
            if sh.exposure != k.exposure {
                sh.exposure = k.exposure;
                self.dirty.insert(shared_key(sh.id));
            }
        }
        for x in std::mem::take(&mut self.raising) {
            let Some(r) = self.rounds.get_mut(&x.round) else {
                continue;
            };
            self.dirty.insert(round_key(x.round));
            if x.item == usize::MAX || refused.contains(&x.item) {
                // The kernel would not lock it: the choice is dropped, and the round waits.
                r.choice = None;
                r.stage = Stage::Choose {
                    deadline_ms: x.deadline_ms,
                };
            } else {
                r.stake += x.amount;
            }
        }
        for (item, id) in std::mem::take(&mut self.stepping) {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            self.dirty.insert(round_key(id));
            if refused.contains(&item) {
                r.stage = Stage::Broken;
                continue;
            }
            let wait = registry.get(r.game).map_or(0, |g| g.decision_ms());
            r.stage = Stage::Choose {
                deadline_ms: deadline(time_ms, wait),
            };
            self.events.push(HouseEvent::Stepped {
                round: id,
                account: r.account,
            });
        }
        for (item, id) in std::mem::take(&mut self.settling) {
            let Some(r) = self.rounds.get_mut(&id) else {
                continue;
            };
            if refused.contains(&item) {
                r.stage = Stage::Broken;
                self.dirty.insert(round_key(id));
                continue;
            }
            let r = self.rounds.remove(&id).expect("just seen");
            self.dirty.insert(round_key(id));
            let Some(settled) = r.settled else {
                self.events.push(HouseEvent::Returned { round: id });
                continue;
            };
            let (edge, paid, queued) = effects
                .iter()
                .find_map(|e| match e {
                    Effect::HouseSettled {
                        round,
                        edge,
                        paid,
                        queued,
                        ..
                    } if *round == id => Some((*edge, *paid, *queued)),
                    _ => None,
                })
                .unwrap_or_default();
            let returned = settled.returned();
            let t = self.totals.entry((r.account, r.game)).or_default();
            t.rounds += 1;
            t.staked += r.stake;
            t.returned += returned;
            t.edge += edge;
            self.dirty.insert(totals_key(&r.account, r.game));
            let list = self.recent.entry(r.account).or_default();
            list.insert(
                0,
                Record {
                    id,
                    tx: r.tx,
                    game: r.game,
                    bets: r.bets,
                    returns: settled.returns,
                    outcome: settled.outcome,
                    edge,
                    paid,
                    queued,
                    height,
                },
            );
            list.truncate(RECENT);
            self.dirty.insert(recent_key(&r.account));
            self.events.push(HouseEvent::Settled {
                round: id,
                account: r.account,
                returned,
                edge,
                queued,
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
        w.u32(self.shared.len() as u32);
        for s in self.shared.values() {
            w.bytes(&encode_shared(s));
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

    /// The state [`Houses::encode`] wrote, playing this build's games.
    pub fn decode(bytes: &[u8]) -> Option<Houses> {
        let mut r = Reader::new(bytes);
        let mut h = Houses::new();
        h.next_round = r.u64()?;
        for _ in 0..r.count(4)? {
            let round = decode_round(r.bytes()?)?;
            h.rounds.insert(round.id, round);
        }
        for _ in 0..r.count(4)? {
            let s = decode_shared(r.bytes()?)?;
            h.shared.insert(s.id, s);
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

/// The block time a choice's time runs out at: `wait` after `now`, or never.
fn deadline(now: u64, wait: u64) -> u64 {
    if wait == 0 {
        u64::MAX
    } else {
        now.saturating_add(wait)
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

fn write_amounts(w: &mut Writer, list: &[u128]) {
    w.u32(list.len() as u32);
    for x in list {
        w.u128(*x);
    }
}

fn read_amounts(r: &mut Reader) -> Option<Vec<u128>> {
    let mut out = Vec::new();
    for _ in 0..r.count(16)? {
        out.push(r.u128()?);
    }
    Some(out)
}

/// An open round's leaf (`docs/build/HOUSE-API.md`, "Leaves"): id, account, game, bets, the
/// quote (stake, most stake, max profit, C whole and its remainder, long), the stake now, the
/// bet's height, the steps drawn, what it has shown, the choice waiting, its shared round, the
/// stage, and what it drew once decided.
pub fn encode_round(r: &Round) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(r.id);
    w.fixed(&r.account.0);
    w.u32(r.game.0);
    write_bets(&mut w, &r.bets);
    w.u128(r.quote.stake);
    w.u128(r.quote.most_stake);
    w.u128(r.quote.max_profit);
    w.u128(r.quote.cost);
    w.u128(r.quote.cost_frac);
    w.u8(u8::from(r.quote.long));
    w.u128(r.stake);
    w.u64(r.height);
    w.u32(r.step);
    w.bytes(&r.shown);
    match r.choice {
        None => w.u8(0),
        Some(c) => {
            w.u8(1);
            w.u8(c);
        }
    }
    match r.shared {
        None => w.u8(0),
        Some(id) => {
            w.u8(1);
            w.u64(id);
        }
    }
    w.fixed(&r.tx);
    match r.stage {
        Stage::Seed { target } => {
            w.u8(0);
            w.u64(target.term);
            w.u64(target.view);
        }
        Stage::Settling => w.u8(1),
        Stage::Broken => w.u8(2),
        Stage::Choose { deadline_ms } => {
            w.u8(3);
            w.u64(deadline_ms);
        }
        Stage::Joining => w.u8(4),
        Stage::Stepping => w.u8(5),
    }
    match &r.settled {
        None => w.u8(0),
        Some(s) => {
            w.u8(1);
            w.bytes(&s.outcome);
            write_amounts(&mut w, &s.returns);
        }
    }
    w.0
}

fn read_flag(r: &mut Reader) -> Option<bool> {
    match r.u8()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// A round from its leaf.
pub fn decode_round(bytes: &[u8]) -> Option<Round> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let account = AccountId(r.arr()?);
    let game = GameId(r.u32()?);
    let bets = read_bets(&mut r)?;
    let quote = Quote {
        stake: r.u128()?,
        most_stake: r.u128()?,
        max_profit: r.u128()?,
        cost: r.u128()?,
        cost_frac: r.u128()?,
        long: read_flag(&mut r)?,
    };
    let stake = r.u128()?;
    let height = r.u64()?;
    let step = r.u32()?;
    let shown = r.bytes()?.to_vec();
    let choice = match r.u8()? {
        0 => None,
        1 => Some(r.u8()?),
        _ => return None,
    };
    let shared = match r.u8()? {
        0 => None,
        1 => Some(r.u64()?),
        _ => return None,
    };
    let tx = r.arr()?;
    let stage = match r.u8()? {
        0 => Stage::Seed {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        1 => Stage::Settling,
        2 => Stage::Broken,
        3 => Stage::Choose {
            deadline_ms: r.u64()?,
        },
        4 => Stage::Joining,
        5 => Stage::Stepping,
        _ => return None,
    };
    let settled = match r.u8()? {
        0 => None,
        1 => Some(Settled {
            outcome: r.bytes()?.to_vec(),
            returns: read_amounts(&mut r)?,
        }),
        _ => return None,
    };
    r.done().then_some(Round {
        id,
        account,
        game,
        bets,
        quote,
        stake,
        stage,
        height,
        step,
        shown,
        choice,
        shared,
        tx,
        settled,
    })
}

/// An open shared round's leaf: id, game, its books' numbers, its exposure, and its stage (0 and the block
/// time its window closes at, or 1 and the view whose seed draws it).
pub fn encode_shared(s: &Shared) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(s.id);
    w.u32(s.game.0);
    w.u32(s.books.len() as u32);
    for b in &s.books {
        w.u64(*b);
    }
    w.u128(s.exposure);
    match s.stage {
        Joining::Open { until_ms } => {
            w.u8(0);
            w.u64(until_ms);
        }
        Joining::Seed { target } => {
            w.u8(1);
            w.u64(target.term);
            w.u64(target.view);
        }
    }
    w.0
}

/// A shared round from its leaf.
pub fn decode_shared(bytes: &[u8]) -> Option<Shared> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let game = GameId(r.u32()?);
    let mut books = Vec::new();
    for _ in 0..r.count(8)? {
        books.push(r.u64()?);
    }
    let exposure = r.u128()?;
    let stage = match r.u8()? {
        0 => Joining::Open { until_ms: r.u64()? },
        1 => Joining::Seed {
            target: SeedId {
                term: r.u64()?,
                view: r.u64()?,
            },
        },
        _ => return None,
    };
    r.done().then_some(Shared {
        id,
        game,
        books,
        exposure,
        stage,
    })
}

/// An account's totals at a game: rounds (8), staked, returned, EDGE (16 each).
pub fn encode_totals(t: &Totals) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(t.rounds);
    w.u128(t.staked);
    w.u128(t.returned);
    w.u128(t.edge);
    w.0
}

fn read_totals(r: &mut Reader) -> Option<Totals> {
    Some(Totals {
        rounds: r.u64()?,
        staked: r.u128()?,
        returned: r.u128()?,
        edge: r.u128()?,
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
        w.fixed(&x.tx);
        w.u32(x.game.0);
        write_bets(&mut w, &x.bets);
        write_amounts(&mut w, &x.returns);
        w.bytes(&x.outcome);
        w.u128(x.edge);
        w.u128(x.paid);
        w.u128(x.queued);
        w.u64(x.height);
    }
    w.0
}

/// Recent settled rounds from their leaf.
pub fn decode_records(bytes: &[u8]) -> Option<Vec<Record>> {
    let mut r = Reader::new(bytes);
    let mut out = Vec::new();
    for _ in 0..r.count(8)? {
        out.push(Record {
            id: r.u64()?,
            tx: r.arr()?,
            game: GameId(r.u32()?),
            bets: read_bets(&mut r)?,
            returns: read_amounts(&mut r)?,
            outcome: r.bytes()?.to_vec(),
            edge: r.u128()?,
            paid: r.u128()?,
            queued: r.u128()?,
            height: r.u64()?,
        });
    }
    r.done().then_some(out)
}
