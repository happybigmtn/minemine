//! House mode's money: the EDGE-1 economy of rsociety-company `products/edge` (`docs/ECONOMY.md`
//! there, sections 2, 3.1, 3.2, 3.4, 3.5, 3.10), built here at its stage 1 (GDD decision 146;
//! `docs/build/HOUSE-MODE.md`).
//!
//! - **Payouts are the game's.** The house layer (`chain/house`) settles every book by the
//!   standard game's payout, edge included; nothing here changes a payout. A book returns at most
//!   its stake and the maximum profit frozen when it was accepted.
//! - **Admission refuses whole books (A1 to A4).** With capacity `K = max(K_min, E)`: a book's
//!   maximum profit at most 2% of K, a table's accepted in the hour at most 10%, a table's open
//!   at most 10%, all open at most K. Stage 1 has no Lundberg buffer or certificate (A5, A6):
//!   `K` has no three days of income in it and the floor is the donated floor K0.
//! - **Winners are never cut.** The stake comes back first; profit is paid from house cash, and
//!   what cash cannot pay waits in a strict first-in, first-out queue that every MINE the house
//!   takes in pays first. Nothing is split while it is not empty.
//! - **EDGE.** Each book's expected cost C, frozen at acceptance, issues `kappa x C` EDGE
//!   (`kappa = 1`) to its player when it settles, win or lose. Units finalized on day f join the
//!   eligible supply S at the close of day f + 1, before that close's split.
//! - **The daily close.** The day's earnings X (stakes won less profit won, never below zero)
//!   are split by the house's equity E against the tiers: below a third of the allocation all to
//!   the house, up to the allocation half and half, from the allocation all to the stakers; a
//!   close that crosses a tier splits piecewise. No staker share is paid that would leave the
//!   house below its floor `K0 + R`. Before the sunset the genesis stake S_v takes
//!   `S_v / (S + S_v)` of the staker share into retained capital R, which never leaves the house.
//!   Holders are paid through a reward index at 10^18 with an exact carry; each account settles
//!   lazily and claims what it has accrued.
//! - **Only ordinary MINE.** A book stakes and pays ordinary MINE only: the bank is one pool
//!   across every account, so a bound, mined or unchecked stake lost into it would leave as
//!   ordinary MINE in another account's win, which only a public tournament may do (decision 74).

use crate::effect::{Effect, Refusal, Returned};
use crate::num::{add, div_rem_wide, mul_div, mul_wide, part, sub, Amount};
use crate::params::HouseParams;
use crate::state::{EdgeAccount, Exposure, HouseBank, HouseRound, Queued, State};
use crate::types::{AccountId, GameId};

/// 10^18: the scale of the reward index and of every sub-unit remainder.
pub const SCALE: u128 = 1_000_000_000_000_000_000;

/// The first casino game's number. Casino games are numbered from here, apart from every
/// tournament game, so that a tournament's fault never suspends a casino game or the reverse:
/// `CASINO_FIRST + i` is switched on by bit `i` of `HouseBank::games` (at most 32 games).
pub const CASINO_FIRST: u32 = 100;

/// The bit of a casino game in `HouseBank::games`, if it is one.
pub fn game_bit(game: GameId) -> Option<u32> {
    game.0
        .checked_sub(CASINO_FIRST)
        .filter(|i| *i < 32)
        .map(|i| 1u32 << i)
}

/// Whether a casino game takes books now.
pub fn is_on(s: &State, game: GameId) -> bool {
    game_bit(game).is_some_and(|b| s.house.games & b != 0)
}

/// The team switches a casino game on or off.
pub(crate) fn switch(s: &mut State, game: GameId, on: bool) -> Result<(), Refusal> {
    let bit = game_bit(game).ok_or(Refusal::HouseShut)?;
    if on {
        s.house.games |= bit;
    } else {
        s.house.games &= !bit;
    }
    Ok(())
}

/// The genesis allocation into house cash.
pub(crate) fn genesis(s: &mut State) {
    let a = s.params.house.allocation;
    s.house.cash = a;
    s.house.allocation = a;
    s.house.games = s.params.house.games;
}

/// House equity E: house cash less queue debt, at least zero (a negative E is in the first tier).
pub fn equity(s: &State) -> Amount {
    s.house.cash.saturating_sub(s.house.queue_debt)
}

/// Capacity K at stage 1: `max(K_min, E)`.
pub fn capacity(s: &State) -> Amount {
    equity(s).max(s.params.house.k_min)
}

/// The tier a given equity is in: 1, 2 or 3.
pub fn tier(s: &State, equity: Amount) -> u8 {
    let p = &s.params.house;
    if equity < p.tier2_from {
        1
    } else if equity < p.tier3_from {
        2
    } else {
        3
    }
}

fn hour_of(s: &State) -> u64 {
    hour_at(s.params.genesis_ms, s.time_ms)
}

/// The hour A2 counts in at block time `time_ms`: whole hours of the clock since genesis.
pub fn hour_at(genesis_ms: u64, time_ms: u64) -> u64 {
    (time_ms - genesis_ms.min(time_ms)) / 3_600_000
}

/// Which admission rule a book of `max_profit` at `game` would break now, if any: 1 to 4.
pub fn admission(s: &State, game: GameId, max_profit: Amount) -> Option<u8> {
    let p = s.params.house;
    let k = capacity(s);
    let table = s.house_tables.get(&game).copied().unwrap_or_default();
    let hour = if table.hour == hour_of(s) {
        table.hour_profit
    } else {
        0
    };
    if max_profit > part(k, p.book_bps) {
        Some(1)
    } else if add(hour, max_profit) > part(k, p.table_hour_bps) {
        Some(2)
    } else if add(table.open, max_profit) > part(k, p.table_open_bps) {
        Some(3)
    } else if add(s.house.open_profit, max_profit) > part(k, p.open_bps) {
        Some(4)
    } else {
        None
    }
}

/// The most profit one more book at `game` could have and be admitted now: the least room under
/// A1 to A4. A read shows it, divided by a bet's profit per unit, as the largest stake.
pub fn headroom(s: &State, game: GameId) -> Amount {
    let table = s.house_tables.get(&game).copied().unwrap_or_default();
    headroom_of(&s.params.house, &s.house, table, hour_of(s))
}

/// [`headroom`] from the house's leaf, a game's exposure leaf and the hour since genesis: what a
/// light client works out from proven leaves.
pub fn headroom_of(p: &HouseParams, house: &HouseBank, table: Exposure, hour: u64) -> Amount {
    let k = house
        .cash
        .saturating_sub(house.queue_debt)
        .max(p.k_min);
    let used = if table.hour == hour {
        table.hour_profit
    } else {
        0
    };
    part(k, p.book_bps)
        .min(part(k, p.table_hour_bps).saturating_sub(used))
        .min(part(k, p.table_open_bps).saturating_sub(table.open))
        .min(part(k, p.open_bps).saturating_sub(house.open_profit))
}

/// A book lands: admitted whole or refused whole, its stake locked and its quote frozen.
#[allow(clippy::too_many_arguments)]
pub(crate) fn bet(
    s: &mut State,
    who: AccountId,
    round: u64,
    game: GameId,
    stake: Amount,
    max_profit: Amount,
    cost: Amount,
    cost_frac: u128,
) -> Result<(), Refusal> {
    if s.opened.tables_day == 0 {
        return Err(Refusal::TablesShut);
    }
    if !is_on(s, game) {
        return Err(Refusal::HouseShut);
    }
    if round < s.house.next_round || round == u64::MAX || s.house_rounds.contains_key(&round) {
        return Err(Refusal::HouseRound);
    }
    // The project's keys play no book, and a delegated key may only buy in (invariant 9).
    if s.is_project_key(&who) || s.sessions.contains_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let p = s.params.house;
    // C is at most the stake (a book's expected cost cannot pass what it puts in).
    if stake < p.min_stake || cost > stake || cost_frac >= SCALE || (cost == stake && cost_frac > 0)
    {
        return Err(Refusal::HouseStake);
    }
    if admission(s, game, max_profit).is_some() {
        return Err(Refusal::HouseLimit);
    }
    s.debit(who, stake)?;
    let hour = hour_of(s);
    let mut table = s.house_tables.get(&game).copied().unwrap_or_default();
    if table.hour != hour {
        table.hour = hour;
        table.hour_profit = 0;
    }
    table.hour_profit = add(table.hour_profit, max_profit);
    table.open = add(table.open, max_profit);
    s.house_tables.insert(game, table);
    s.house.open_profit = add(s.house.open_profit, max_profit);
    s.house.next_round = round + 1;
    let opened_ms = s.time_ms;
    s.house_rounds.insert(
        round,
        HouseRound {
            account: who,
            game,
            stake,
            max_profit,
            cost,
            cost_frac,
            opened_ms,
        },
    );
    Ok(())
}

/// Takes a book's exposure off its table and the house.
fn close_exposure(s: &mut State, round: &HouseRound) {
    s.house.open_profit -= round.max_profit;
    let mut table = s.house_tables.get(&round.game).copied().unwrap_or_default();
    table.open -= round.max_profit;
    if table == Exposure::default() {
        s.house_tables.remove(&round.game);
    } else {
        s.house_tables.insert(round.game, table);
    }
}

/// House cash grew: the queue is paid from it first, oldest entry first, the head in part if
/// need be (EDGE-1 section 3.5).
fn harvest(s: &mut State, fx: &mut Vec<Effect>) {
    while s.house.queue_debt > 0 && s.house.cash > 0 {
        let entry = s.house.queue_head;
        let Some(mut q) = s.house_queue.get(&entry).copied() else {
            // Unreachable: the debt is the entries' sum (`invariants.rs`).
            s.house.queue_head += 1;
            continue;
        };
        let pay = q.owed.min(s.house.cash);
        s.house.cash -= pay;
        s.house.paid = add(s.house.paid, pay);
        s.house.queue_debt -= pay;
        q.owed -= pay;
        s.credit(q.account, pay);
        fx.push(Effect::HouseQueuePaid {
            entry,
            account: q.account,
            amount: pay,
        });
        if q.owed == 0 {
            s.house_queue.remove(&entry);
            s.house.queue_head += 1;
        } else {
            s.house_queue.insert(entry, q);
        }
    }
}

/// The house layer decides a book: it returns `returned`, the stake included.
pub(crate) fn settle(
    s: &mut State,
    id: u64,
    returned: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = *s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    if returned > add(round.stake, round.max_profit) {
        return Err(Refusal::HouseStake);
    }
    s.house_rounds.remove(&id);
    close_exposure(s, &round);
    let who = round.account;
    // Principal first, from the locked stake.
    s.credit(who, returned.min(round.stake));
    let (mut paid, mut queued) = (0, 0);
    if returned < round.stake {
        let won = round.stake - returned;
        s.house.cash = add(s.house.cash, won);
        s.house.won = add(s.house.won, won);
        s.house.day_won = add(s.house.day_won, won);
        harvest(s, fx);
    } else {
        let profit = returned - round.stake;
        s.house.day_lost = add(s.house.day_lost, profit);
        if s.house.queue_debt == 0 {
            paid = profit.min(s.house.cash);
            s.house.cash -= paid;
            s.house.paid = add(s.house.paid, paid);
            s.credit(who, paid);
        }
        queued = profit - paid;
        if queued > 0 {
            let entry = s.house.queue_tail;
            s.house.queue_tail += 1;
            s.house.queue_debt = add(s.house.queue_debt, queued);
            s.house_queue.insert(
                entry,
                Queued {
                    account: who,
                    owed: queued,
                    round: id,
                },
            );
        }
    }
    let edge = issue(s, who, round.cost, round.cost_frac);
    fx.push(Effect::HouseSettled {
        round: id,
        account: who,
        game: round.game,
        stake: round.stake,
        max_profit: round.max_profit,
        returned,
        paid,
        queued,
        edge,
    });
    Ok(())
}

/// Returns a book whole, before its chance was used: the stake, and no EDGE.
pub(crate) fn give_back(
    s: &mut State,
    id: u64,
    why: Returned,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = s.house_rounds.remove(&id).ok_or(Refusal::HouseRound)?;
    close_exposure(s, &round);
    s.credit(round.account, round.stake);
    fx.push(Effect::HouseReturned {
        round: id,
        account: round.account,
        stake: round.stake,
        why,
    });
    Ok(())
}

/// Returns every open book across a gap, and any book open past its limit: a guard against a
/// fault of the house layer.
pub(crate) fn sweep(s: &mut State, gap: bool, fx: &mut Vec<Effect>) {
    let max = s.params.house.round_max_ms;
    let now = s.time_ms;
    let due: Vec<u64> = s
        .house_rounds
        .iter()
        .filter(|(_, r)| gap || now - r.opened_ms.min(now) > max)
        .map(|(id, _)| *id)
        .collect();
    for id in due {
        let why = if gap { Returned::Gap } else { Returned::TooOld };
        let _ = give_back(s, id, why, fx);
    }
}

/// `units x delta / 10^18` as whole units and a remainder in 10^-18 of a unit.
fn accrue(units: Amount, delta: u128) -> (Amount, u128) {
    let (hi, lo) = mul_wide(units, delta);
    div_rem_wide(hi, lo, SCALE).unwrap_or((Amount::MAX, 0))
}

/// An account's EDGE brought up to date with every close since its last touch: pending units
/// whose activation close has passed join its eligible units, each collecting the index from the
/// close it was finalized at, and everything eligible collects the index since the checkpoint.
///
/// A pure function of the account's own record, the index and the closes it names: settling one
/// account reads nothing else and copies no state (the claim finding of `CASINO-GRILL.md`). Its
/// work is one step for each pending entry, and an account has at most one entry a day.
pub fn settled(a: &EdgeAccount, index: u128, closes: &crate::store::Map<u64, u128>) -> EdgeAccount {
    let mut a = a.clone();
    let add_accrual = |a: &mut EdgeAccount, (q, r): (Amount, u128)| {
        a.accrued = add(a.accrued, q);
        a.accrued_frac += r;
        if a.accrued_frac >= SCALE {
            a.accrued_frac -= SCALE;
            a.accrued = add(a.accrued, 1);
        }
    };
    let since = accrue(a.eligible, index - a.checkpoint);
    add_accrual(&mut a, since);
    a.checkpoint = index;
    let mut still = Vec::new();
    for (day, units) in std::mem::take(&mut a.pending) {
        match (closes.get(&(day + 1)), closes.get(&day)) {
            (Some(_), Some(at)) => {
                let since = accrue(units, index - at);
                add_accrual(&mut a, since);
                a.eligible = add(a.eligible, units);
            }
            _ => still.push((day, units)),
        }
    }
    a.pending = still;
    a
}

/// Writes an account's settled EDGE back, if it has any.
fn settle_account(s: &mut State, who: AccountId) {
    if let Some(a) = s.house_edge.get(&who) {
        let a = settled(a, s.house.index, &s.house_closes);
        s.house_edge.insert(who, a);
    }
}

/// Issues `kappa x C` EDGE to an account for a settled book; returns the whole units issued.
fn issue(s: &mut State, who: AccountId, cost: Amount, frac: u128) -> Amount {
    if cost == 0 && frac == 0 {
        return 0;
    }
    settle_account(s, who);
    let day = s.day;
    let mut a = s.house_edge.get(&who).cloned().unwrap_or(EdgeAccount {
        checkpoint: s.house.index,
        ..EdgeAccount::default()
    });
    a.frac += frac;
    let units = add(cost, a.frac / SCALE);
    a.frac %= SCALE;
    if units > 0 {
        match a.pending.last_mut() {
            Some((d, u)) if *d == day => *u = add(*u, units),
            _ => a.pending.push((day, units)),
        }
        let pending = s.house_pending.get(&day).copied().unwrap_or(0);
        s.house_pending.insert(day, add(pending, units));
        s.house.issued = add(s.house.issued, units);
    }
    s.house_edge.insert(who, a);
    units
}

/// The tiers' split of earnings `x` from equity `e`: (house, stakers), `house + stakers = x`.
/// Each row fills the house to its upper edge at its rate before the next applies.
pub fn split(s: &State, e: Amount, x: Amount) -> (Amount, Amount) {
    let p = &s.params.house;
    // (upper edge, house share numerator, denominator); the last row is unbounded.
    let rows = [
        (p.tier2_from, 1u128, 1u128),
        (p.tier3_from, 1, 2),
        (Amount::MAX, 0, 1),
    ];
    let (mut h, mut left) = (e, x);
    let (mut house, mut stakers) = (0, 0);
    for (hi, num, den) in rows {
        if left == 0 {
            break;
        }
        if h >= hi {
            continue;
        }
        if num == 0 {
            stakers = add(stakers, left);
            left = 0;
        } else if hi == Amount::MAX {
            let take = mul_div(left, num, den);
            house = add(house, take);
            stakers = add(stakers, left - take);
            left = 0;
        } else {
            // The earnings that fill the house to the edge at this rate, rounded up.
            let room = hi - h;
            let need = crate::num::checked_mul_div(room, den, num)
                .map(|q| q + u128::from(q * num < room * den))
                .unwrap_or(Amount::MAX);
            let take = left.min(need);
            let to_house = room.min(mul_div(take, num, den));
            house = add(house, to_house);
            stakers = add(stakers, take - to_house);
            h = add(h, to_house);
            left -= take;
        }
    }
    (house, stakers)
}

/// The closes of the days from `from` to `to - 1`, at the first block of day `to`. Only the
/// first carries the earnings since the last close; a day no block fell in earned nothing.
pub(crate) fn closes(s: &mut State, from: u64, to: u64, fx: &mut Vec<Effect>) {
    for day in from.max(s.house.closed)..to {
        close(s, day, day == from, fx);
    }
}

fn close(s: &mut State, day: u64, first: bool, fx: &mut Vec<Effect>) {
    let p = s.params.house;
    harvest(s, fx);
    // Units finalized the day before join S, before the split.
    let mut activated = false;
    if day >= 1 {
        if let Some(units) = s.house_pending.remove(&(day - 1)) {
            s.house.supply = add(s.house.supply, units);
            activated = true;
        }
    }
    let equity = equity(s);
    let earnings = if first {
        s.house.day_won.saturating_sub(s.house.day_lost)
    } else {
        0
    };
    s.house.day_won = 0;
    s.house.day_lost = 0;
    let (mut house, mut stakers, mut holders, mut retained, mut step) = (earnings, 0, 0, 0, 0);
    if s.house.queue_debt == 0 && earnings > 0 {
        (house, stakers) = split(s, equity, earnings);
        // The floor's gate: no staker share is paid that would leave the house below K0 + R.
        let floor = add(p.floor, s.house.retained);
        let paid = stakers.min(equity.saturating_sub(floor));
        let supply = s.house.supply;
        holders = if supply == 0 {
            0
        } else if day < p.sunset_day {
            mul_div(paid, supply, add(supply, p.genesis_stake))
        } else {
            paid
        };
        if holders > 0 {
            // pay = holders x 10^18 + carry; step = pay / S; carry = pay - step x S.
            let (hi, lo) = mul_wide(holders, SCALE);
            let (lo, carried) = lo.overflowing_add(s.house.carry);
            let hi = hi + u128::from(carried);
            match div_rem_wide(hi, lo, supply) {
                Some((q, r)) if s.house.index.checked_add(q).is_some() => {
                    step = q;
                    s.house.index += q;
                    s.house.carry = r;
                    s.house.cash -= holders;
                    s.house.committed = add(s.house.committed, holders);
                }
                // An index step that would overflow keeps the cash in the house (EDGE-1 3.2).
                _ => holders = 0,
            }
        }
        // What the genesis stake withheld is retained capital; what the gate trimmed stays
        // with the house as house cash.
        retained = paid - holders;
        s.house.retained = add(s.house.retained, retained);
    }
    s.house_closes.insert(day, s.house.index);
    s.house.closed = day + 1;
    // A close that earned nothing and activated nothing changed nothing worth a record.
    if earnings == 0 && !activated {
        return;
    }
    fx.push(Effect::HouseClosed {
        day,
        equity,
        earnings,
        house,
        stakers,
        holders,
        retained,
        step,
        supply: s.house.supply,
    });
}

/// An account takes what the index has accrued to its EDGE, into its ordinary MINE. It costs
/// one settlement of the account's own record (`settled`) and nothing else.
pub(crate) fn claim(s: &mut State, who: AccountId, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    let a = s.house_edge.get(&who).ok_or(Refusal::ZeroAmount)?;
    let mut a = settled(a, s.house.index, &s.house_closes);
    // A refused claim changes nothing, not even the account's checkpoint.
    if a.accrued == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let amount = a.accrued;
    a.accrued = 0;
    a.claimed = add(a.claimed, amount);
    s.house_edge.insert(who, a);
    s.house.claimed = add(s.house.claimed, amount);
    // Unreachable short of a broken index: every claim is inside what closes committed.
    let _ = sub(s.house.committed, s.house.claimed);
    s.credit(who, amount);
    fx.push(Effect::HouseClaimed {
        account: who,
        amount,
    });
    Ok(())
}

/// An account's EDGE as it stands now, with every close applied: what a read shows.
pub fn edge_of(s: &State, who: &AccountId) -> EdgeAccount {
    s.house_edge
        .get(who)
        .map(|a| settled(a, s.house.index, &s.house_closes))
        .unwrap_or_default()
}
