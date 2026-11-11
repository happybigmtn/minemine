//! Held buy-ins, table pools and their division, session keys and mandates (GDD 9.3, 10.7
//! invariants 5 to 9). The table layer decides who sits where and how a pool is divided; the kernel
//! holds the money and checks that every division adds up.

use crate::effect::{Effect, Refusal, Returned};
use crate::instruct;
use crate::num::{add, part, sub, Amount};
use crate::state::{Hold, Seat, Session, State, Table};
use crate::types::{AccountId, GameId, Lobby, Payee, RuleAccount, TableId, TableKind};

/// Counts one entry to a lobby against the payer's allowance for this minute.
fn count_enter(s: &mut State, payer: AccountId) -> Result<(), Refusal> {
    let minute = (s.time_ms - s.params.genesis_ms.min(s.time_ms)) / 60_000;
    let limit = s.params.enters_a_minute;
    let lane = &mut s.account(payer).lane;
    if lane.enter_minute != minute {
        lane.enter_minute = minute;
        lane.enters = 0;
    }
    if lane.enters >= limit {
        return Err(Refusal::AllowanceSpent);
    }
    lane.enters += 1;
    Ok(())
}

/// Counts one leaving of a lobby against the payer's allowance for this ten minutes.
fn count_leave(s: &mut State, payer: AccountId) -> Result<(), Refusal> {
    let window = (s.time_ms - s.params.genesis_ms.min(s.time_ms)) / 600_000;
    let limit = s.params.leaves_in_ten_minutes;
    let lane = &mut s.account(payer).lane;
    if lane.leave_window != window {
        lane.leave_window = window;
        lane.leaves = 0;
    }
    if lane.leaves >= limit {
        return Err(Refusal::AllowanceSpent);
    }
    lane.leaves += 1;
    Ok(())
}

/// A key enters a lobby and its buy-in is held.
pub(crate) fn enter(s: &mut State, signer: AccountId, lobby: Lobby) -> Result<(), Refusal> {
    if s.opened.tables_day == 0 {
        return Err(Refusal::TablesShut);
    }
    let buy_in = *s
        .params
        .tiers
        .get(lobby.tier as usize)
        .ok_or(Refusal::NoSuchTier)?;
    if s.holds.contains_key(&(lobby, signer)) {
        return Err(Refusal::AlreadyHeld);
    }
    let kind = lobby.kind();
    let hold = if s.params.keys.bots.contains(&signer) {
        // Project bots sit only at the lowest tier, and lose at most the day's budget (GDD 9.3).
        if kind != TableKind::Lowest {
            return Err(Refusal::BotsOut);
        }
        let lost = s.budgets.bots_spent.saturating_sub(s.budgets.bots_back);
        let budget = s.params.halved(s.params.bots_daily_budget, s.epoch);
        if add(lost, buy_in) > budget || s.rule_balance(RuleAccount::Bots) < buy_in {
            return Err(Refusal::BotsOut);
        }
        s.rule_sub(RuleAccount::Bots, buy_in);
        s.budgets.bots_spent = add(s.budgets.bots_spent, buy_in);
        Hold {
            payee: Payee::Bots,
            amount: buy_in,
            bound: 0,
        }
    } else if let Some(session) = s.sessions.get(&signer).copied() {
        // A delegated key spends at most its budget, and only on buy-ins (invariant 9). A mandate
        // is valid only where the chain chooses the table (GDD 11A).
        if s.epoch > session.expires_epoch
            || session.escrow < buy_in
            || (session.agent_bps > 0 && kind != TableKind::Batched)
        {
            return Err(Refusal::SessionRefused);
        }
        count_enter(s, session.owner)?;
        if let Some(live) = s.sessions.get_mut(&signer) {
            live.escrow -= buy_in;
            live.open += 1;
        }
        let payee = if session.agent_bps > 0 {
            Payee::Mandate(signer)
        } else {
            Payee::Session(signer)
        };
        Hold {
            payee,
            amount: buy_in,
            bound: 0,
        }
    } else {
        if s.is_service_key(&signer) {
            return Err(Refusal::NotAllowed);
        }
        let account = s.accounts.get(&signer).ok_or(Refusal::NoAccount)?;
        // Bound MINE can only become a buy-in at the lowest tier's public tables (invariant 4).
        let bound = if kind == TableKind::Lowest {
            account.bound.min(buy_in)
        } else {
            0
        };
        if account.mine < buy_in - bound {
            return Err(Refusal::Insufficient);
        }
        count_enter(s, signer)?;
        let account = s.account(signer);
        account.bound -= bound;
        account.mine -= buy_in - bound;
        Hold {
            payee: Payee::Account(signer),
            amount: buy_in,
            bound,
        }
    };
    s.holds.insert((lobby, signer), hold);
    Ok(())
}

/// Returns a held buy-in to where it came from, in full, bound MINE as bound MINE.
fn give_back(s: &mut State, payee: Payee, amount: Amount, bound: Amount) {
    match payee {
        Payee::Account(id) => {
            let account = s.account(id);
            account.mine = add(account.mine, amount - bound);
            account.bound = add(account.bound, bound);
        }
        Payee::Bots => {
            s.rule_add(RuleAccount::Bots, amount);
            s.budgets.bots_back = add(s.budgets.bots_back, amount);
        }
        Payee::Session(key) | Payee::Mandate(key) => match s.sessions.get_mut(&key) {
            Some(session) => {
                session.escrow = add(session.escrow, amount);
                session.open = session.open.saturating_sub(1);
            }
            // Unreachable: a delegation with a buy-in held cannot be revoked. If it ever were, the
            // money goes to the key and is not lost.
            None => s.credit(key, amount),
        },
    }
}

/// A key leaves a lobby before it was seated.
pub(crate) fn leave(s: &mut State, signer: AccountId, lobby: Lobby) -> Result<(), Refusal> {
    let hold = *s.holds.get(&(lobby, signer)).ok_or(Refusal::NotHeld)?;
    let payer = match hold.payee {
        Payee::Account(id) => Some(id),
        Payee::Session(key) | Payee::Mandate(key) => s.sessions.get(&key).map(|x| x.owner),
        Payee::Bots => None,
    };
    if let Some(payer) = payer {
        count_leave(s, payer)?;
    }
    s.holds.remove(&(lobby, signer));
    give_back(s, hold.payee, hold.amount, hold.bound);
    Ok(())
}

/// The table layer releases a held buy-in.
pub(crate) fn release(s: &mut State, lobby: Lobby, key: AccountId) -> Result<(), Refusal> {
    let hold = s.holds.remove(&(lobby, key)).ok_or(Refusal::NotHeld)?;
    give_back(s, hold.payee, hold.amount, hold.bound);
    Ok(())
}

/// The table layer seats held buy-ins at a new table. Every seat is seated or nothing changes.
pub(crate) fn open(
    s: &mut State,
    table: TableId,
    game: GameId,
    lobby: Lobby,
    seats: &[AccountId],
) -> Result<(), Refusal> {
    if table.0 < s.next_table || table.0 == u64::MAX {
        return Err(Refusal::NoSuchTable);
    }
    if s.suspended.contains(&game) {
        return Err(Refusal::GameSuspended);
    }
    let buy_in = *s
        .params
        .tiers
        .get(lobby.tier as usize)
        .ok_or(Refusal::NoSuchTier)?;
    if seats.len() < s.params.min_seats as usize || seats.len() > s.params.max_seats as usize {
        return Err(Refusal::BadSeats);
    }
    for (i, key) in seats.iter().enumerate() {
        if seats[..i].contains(key) || !s.holds.contains_key(&(lobby, *key)) {
            return Err(Refusal::BadSeats);
        }
    }
    let mut seated = Vec::with_capacity(seats.len());
    let mut pool = 0;
    for key in seats {
        if let Some(hold) = s.holds.remove(&(lobby, *key)) {
            pool = add(pool, hold.amount);
            seated.push(Seat {
                key: *key,
                payee: hold.payee,
                bound: hold.bound,
            });
        }
    }
    s.tables.insert(
        table,
        Table {
            game,
            lobby,
            kind: lobby.kind(),
            buy_in,
            seats: seated,
            pool,
            opened_ms: s.time_ms,
        },
    );
    s.next_table = table.0 + 1;
    Ok(())
}

/// Returns every buy-in of a table in full and removes it.
pub(crate) fn return_table(s: &mut State, id: TableId, why: Returned, effects: &mut Vec<Effect>) {
    if let Some(table) = s.tables.remove(&id) {
        for seat in &table.seats {
            give_back(s, seat.payee, table.buy_in, seat.bound);
        }
        effects.push(Effect::TableReturned {
            table: id,
            pool: table.pool,
            why,
        });
    }
}

/// The account whose money sat in a seat, if it is one that play can reward.
fn earner(s: &State, payee: Payee) -> Option<AccountId> {
    match payee {
        Payee::Account(id) => Some(id),
        Payee::Session(key) | Payee::Mandate(key) => s.sessions.get(&key).map(|x| x.owner),
        Payee::Bots => None,
    }
}

/// Pays one seat its part of the pool.
fn pay(s: &mut State, payee: Payee, amount: Amount, effects: &mut Vec<Effect>) {
    match payee {
        Payee::Account(id) => {
            s.credit(id, amount);
            instruct::mine_arrived(s, id, amount, false, effects);
        }
        Payee::Bots => {
            s.rule_add(RuleAccount::Bots, amount);
            s.budgets.bots_back = add(s.budgets.bots_back, amount);
        }
        // A session key's winnings go only to its owner (invariant 9).
        Payee::Session(key) => {
            let owner = match s.sessions.get_mut(&key) {
                Some(session) => {
                    session.open = session.open.saturating_sub(1);
                    session.owner
                }
                None => key,
            };
            s.credit(owner, amount);
            instruct::mine_arrived(s, owner, amount, false, effects);
        }
        // A mandate's winnings return to its escrow; the agent's share is of the net, at the end.
        Payee::Mandate(key) => match s.sessions.get_mut(&key) {
            Some(session) => {
                session.escrow = add(session.escrow, amount);
                session.open = session.open.saturating_sub(1);
            }
            None => s.credit(key, amount),
        },
    }
}

/// Divides a table's pool: the heat ended, or its game faulted after a completed round.
///
/// The kernel checks the one thing it can: the division, with the rake, is exactly the pool
/// (invariant 7). `split` names seats by position and nothing else, so a wrong division can
/// misdirect this pool among this table's seats and can do nothing more (invariant 5).
pub(crate) fn settle(
    s: &mut State,
    id: TableId,
    split: &[Amount],
    fault: bool,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let table = s.tables.get(&id).ok_or(Refusal::NoSuchTable)?;
    if split.len() != table.seats.len() {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    let pool = table.pool;
    let burned = part(pool, s.params.rake_burn_bps);
    let places = part(pool, s.params.rake_places_bps);
    let stakers = part(pool, s.params.rake_stakers_bps);
    let payable = sub(pool, add(add(burned, places), stakers));
    let mut paid: Amount = 0;
    for amount in split {
        paid = paid
            .checked_add(*amount)
            .ok_or(Refusal::SplitDoesNotAddUp)?;
    }
    if paid > payable {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    // Dust left by division is burned, and is never more than rounding can leave (GDD 9.3).
    let dust = payable - paid;
    if dust > s.params.dust_per_seat.saturating_mul(split.len() as Amount) {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    let table = match s.tables.remove(&id) {
        Some(table) => table,
        None => return Err(Refusal::NoSuchTable),
    };
    // Rake credits and the day's measure of play: only for a heat played to the end at a batched
    // tier, where the chain chose the table (GDD 9.7, 9.5).
    if !fault && table.kind == TableKind::Batched {
        let rake = add(add(burned, places), stakers) / table.seats.len() as Amount;
        for seat in &table.seats {
            let Some(who) = earner(s, seat.payee) else {
                continue;
            };
            let today = s.day;
            let account = s.account(who);
            account.credits = add(account.credits, table.buy_in);
            let (inviter, age) = (account.inviter, today.saturating_sub(account.born_day));
            if s.is_barred(&who) {
                continue;
            }
            let entry = s.revenue.play_today.entry(who).or_insert(0);
            *entry = add(*entry, rake);
            if let Some(inviter) = inviter {
                if age >= s.params.invite_from_day
                    && age < s.params.invite_to_day
                    && !s.is_barred(&inviter)
                {
                    let entry = s.revenue.invite_today.entry(inviter).or_insert(0);
                    *entry = add(*entry, rake);
                }
            }
        }
    }
    for (seat, amount) in table.seats.iter().zip(split) {
        pay(s, seat.payee, *amount, effects);
    }
    s.burn(add(burned, dust));
    s.rule_add(RuleAccount::Places, places);
    s.revenue.mine_today = add(s.revenue.mine_today, stakers);
    effects.push(Effect::TablePaid {
        table: id,
        pool,
        paid,
        burned: add(burned, dust),
        places,
        stakers,
        fault,
    });
    Ok(())
}

/// A game faulted: pay by the last standings, or return everything if no round was completed, and
/// suspend the game until a release (invariant 8).
pub(crate) fn fault(
    s: &mut State,
    id: TableId,
    standings: Option<&[Amount]>,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let game = s.tables.get(&id).ok_or(Refusal::NoSuchTable)?.game;
    match standings {
        Some(split) => settle(s, id, split, true, effects)?,
        None => return_table(s, id, Returned::Fault, effects),
    }
    s.suspended.insert(game);
    Ok(())
}

/// Returns every open table across a gap of more than an hour between two blocks (invariant 6),
/// and any table that has stayed open past its limit.
pub(crate) fn sweep(s: &mut State, gap: bool, effects: &mut Vec<Effect>) {
    if gap {
        let all: Vec<TableId> = s.tables.keys().copied().collect();
        for id in all {
            return_table(s, id, Returned::Gap, effects);
        }
        return;
    }
    // Table numbers rise with time, so the oldest tables come first and the walk stops at the
    // first one young enough.
    while let Some((&id, table)) = s.tables.iter().next() {
        if s.time_ms - table.opened_ms.min(s.time_ms) <= s.params.table_max_ms {
            break;
        }
        return_table(s, id, Returned::TooOld, effects);
    }
}

/// An account sets a budget aside for a key that may only buy in.
pub(crate) fn delegate(
    s: &mut State,
    owner: AccountId,
    key: AccountId,
    budget: Amount,
    expires_epoch: u64,
    agent_bps: u16,
) -> Result<(), Refusal> {
    if key == owner
        || key == s.params.keys.treasury
        || s.is_service_key(&key)
        || s.is_service_key(&owner)
    {
        return Err(Refusal::NotAllowed);
    }
    if s.sessions.contains_key(&key) || s.sessions.contains_key(&owner) || agent_bps as u32 > 10_000
    {
        return Err(Refusal::SessionState);
    }
    if budget == 0 {
        return Err(Refusal::ZeroAmount);
    }
    s.debit(owner, budget)?;
    s.account(key);
    s.sessions.insert(
        key,
        Session {
            owner,
            escrow: budget,
            funded: budget,
            expires_epoch,
            agent_bps,
            open: 0,
        },
    );
    Ok(())
}

/// Ends a delegation and returns what it holds: to the owner, less the agent's share of a
/// mandate's net gain.
pub(crate) fn revoke(s: &mut State, signer: AccountId, key: AccountId) -> Result<(), Refusal> {
    let session = *s.sessions.get(&key).ok_or(Refusal::SessionState)?;
    if signer != session.owner && s.epoch <= session.expires_epoch {
        return Err(Refusal::NotAllowed);
    }
    if session.open > 0 {
        return Err(Refusal::SessionState);
    }
    s.sessions.remove(&key);
    let gain = session.escrow.saturating_sub(session.funded);
    let cut = part(gain, session.agent_bps as u32);
    s.credit(key, cut);
    s.credit(session.owner, session.escrow - cut);
    Ok(())
}
