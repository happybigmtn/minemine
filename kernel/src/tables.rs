//! Held buy-ins, table pools and their division, session keys and mandates (GDD 9.3, 10.7
//! invariants 5 to 9). The table layer decides who sits where and how a pool is divided; the kernel
//! holds the money and checks that every division adds up.

use crate::effect::{Effect, Refusal, Returned};
use crate::instruct;
use crate::num::{add, part, Amount};
use crate::rules::{divide_pool, Division};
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
    let buy_in = s.buy_in(lobby.tier).ok_or(Refusal::NoSuchTier)?;
    if s.holds.contains_key(&(lobby, signer)) {
        return Err(Refusal::AlreadyHeld);
    }
    let kind = lobby.kind();
    let hold = if s.params.keys.bots.contains(&signer) {
        // A house seat sits at a staked public table of any tier, never in a private room
        // (GDD 9.3, "House seats, and the bot pool"; decisions 62 and 64; invariant 6). What the
        // seats may lose in a day is still bounded by the day's budget: the design leaves that
        // bound open (9.3, "What a house seat may lose in a day"), and it is a parameter.
        if kind == TableKind::Room {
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
            mined: 0,
            fresh: 0,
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
            mined: 0,
            fresh: 0,
        }
    } else {
        if s.is_service_key(&signer) {
            return Err(Refusal::NotAllowed);
        }
        let account = s.accounts.get(&signer).ok_or(Refusal::NoAccount)?;
        // A grant's bound MINE can only become a buy-in at the lowest tier's public tables
        // (invariant 4).
        let bound = if kind == TableKind::Lowest {
            account.bound.min(buy_in)
        } else {
            0
        };
        // Mined MINE can only become a buy-in at a public table, never in a private room: a room
        // of two seats would pass it to a second account for the rake (GDD 9.1, "Mined MINE
        // arrives bound"; invariant 4). Checked MINE goes first, since a table frees it.
        let public = lobby.room == 0;
        let mined = if public {
            account.mined.min(buy_in - bound)
        } else {
            0
        };
        // An account may have in play, unchecked, no more MINE than it has had checked
        // (GDD 9.1, proposed).
        let fresh = if public {
            account
                .fresh
                .min(buy_in - bound - mined)
                .min(account.checked.saturating_sub(account.in_play))
        } else {
            0
        };
        let ordinary = buy_in - bound - mined - fresh;
        if account.mine < ordinary {
            return Err(Refusal::Insufficient);
        }
        count_enter(s, signer)?;
        let account = s.account(signer);
        account.bound -= bound;
        account.mined -= mined;
        account.fresh -= fresh;
        account.in_play = add(account.in_play, fresh);
        account.mine -= ordinary;
        Hold {
            payee: Payee::Account(signer),
            amount: buy_in,
            bound,
            mined,
            fresh,
        }
    };
    s.holds.insert((lobby, signer), hold);
    Ok(())
}

/// The parts of a buy-in that were not ordinary MINE: a grant's bound MINE, checked mined MINE
/// and unchecked mined MINE.
type Parts = (Amount, Amount, Amount);

/// Returns a held buy-in to where it came from, in full, each part as what it was.
fn give_back(s: &mut State, payee: Payee, amount: Amount, (bound, mined, fresh): Parts) {
    match payee {
        Payee::Account(id) => {
            let epoch = s.epoch;
            let account = s.account(id);
            account.receive(epoch, amount - bound - mined - fresh);
            account.bound = add(account.bound, bound);
            account.in_play -= account.in_play.min(fresh);
            if account.open_shares > 0 {
                account.fresh = add(account.fresh, fresh);
                s.credit_mined(id, mined);
            } else {
                // Every hour of the account is final: what was unchecked is checked now.
                s.credit_mined(id, add(mined, fresh));
            }
            s.collect_debt(id);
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

/// Returns every buy-in held in a lobby, in full: the ladder moved, and each was held at the old
/// price (GDD 9.3).
pub(crate) fn release_all(s: &mut State) {
    let held: Vec<(Lobby, AccountId)> = s.holds.keys().copied().collect();
    for key in held {
        if let Some(hold) = s.holds.remove(&key) {
            give_back(
                s,
                hold.payee,
                hold.amount,
                (hold.bound, hold.mined, hold.fresh),
            );
        }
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
    give_back(
        s,
        hold.payee,
        hold.amount,
        (hold.bound, hold.mined, hold.fresh),
    );
    Ok(())
}

/// The table layer releases a held buy-in.
pub(crate) fn release(s: &mut State, lobby: Lobby, key: AccountId) -> Result<(), Refusal> {
    let hold = s.holds.remove(&(lobby, key)).ok_or(Refusal::NotHeld)?;
    give_back(
        s,
        hold.payee,
        hold.amount,
        (hold.bound, hold.mined, hold.fresh),
    );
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
    let buy_in = s.buy_in(lobby.tier).ok_or(Refusal::NoSuchTier)?;
    if seats.len() < s.params.min_seats as usize || seats.len() > s.params.max_seats as usize {
        return Err(Refusal::BadSeats);
    }
    for (i, key) in seats.iter().enumerate() {
        if seats[..i].contains(key) || !s.holds.contains_key(&(lobby, *key)) {
            return Err(Refusal::BadSeats);
        }
    }
    // A table kept waiting, which fills more of its seats with house seats so that it can start,
    // sits only at the lowest tier and only beside buy-ins of a grant's bound MINE (invariant 6).
    let (mut house, mut granted) = (0usize, true);
    for key in seats {
        if let Some(hold) = s.holds.get(&(lobby, *key)) {
            if hold.payee == Payee::Bots {
                house += 1;
            } else if hold.bound == 0 {
                granted = false;
            }
        }
    }
    if house > s.params.house_seats_most as usize && (lobby.kind() != TableKind::Lowest || !granted)
    {
        return Err(Refusal::BadSeats);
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
                mined: hold.mined,
                fresh: hold.fresh,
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
            give_back(
                s,
                seat.payee,
                table.buy_in,
                (seat.bound, seat.mined, seat.fresh),
            );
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

/// Pays one seat its part of the pool. `fresh` of its buy-in of `buy_in` was unchecked MINE.
fn pay(
    s: &mut State,
    payee: Payee,
    amount: Amount,
    (fresh, buy_in): (Amount, Amount),
    effects: &mut Vec<Effect>,
) {
    match payee {
        Payee::Account(id) => {
            // What a table pays is ordinary MINE: a public table frees mined MINE (GDD 9.1).
            // Except what was won with unchecked MINE, which cannot be sent or traded before the
            // check (decision 68): the part of the payment that the unchecked part of the buy-in
            // won, rounded up, pays the account's debt first and is then kept with this hour's
            // shares until the hour is final. With every hour of the account final and no debt,
            // nothing is kept.
            let account = s.account(id);
            let mut kept = 0;
            if fresh > 0 && (account.open_shares > 0 || account.debt > 0) {
                kept = amount - crate::num::mul_div(amount, buy_in - fresh, buy_in.max(1));
                let paid = kept.min(account.debt);
                account.debt -= paid;
                s.supply.owed = crate::num::sub(s.supply.owed, paid);
                let held = kept - paid;
                if held > 0 {
                    let epoch = s.epoch;
                    if s.accounts.get(&id).is_some_and(|a| a.open_shares > 0) {
                        let mut share = s.shares.get(&(epoch, id)).copied().unwrap_or_default();
                        share.held = add(share.held, held);
                        s.shares.insert((epoch, id), share);
                    } else {
                        kept = paid;
                    }
                }
            }
            let free = amount - kept;
            s.credit(id, free);
            instruct::mine_arrived(s, id, free, false, effects);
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
    let p = &s.params;
    let Division {
        paid,
        burned,
        dust,
        places,
        stakers,
    } = divide_pool(
        pool,
        split,
        p.rake_burn_bps,
        p.rake_places_bps,
        p.rake_stakers_bps,
        p.dust_per_seat,
    )?;
    let table = match s.tables.remove(&id) {
        Some(table) => table,
        None => return Err(Refusal::NoSuchTable),
    };
    // Rake credits, and the week counted toward a kept newcomer: only for a heat played to the
    // end at a batched tier, where the chain chose the table (GDD 9.7; 9.5, "A kept newcomer").
    // Nothing is paid back for rake.
    let (week, today) = (s.day / 7, s.day + 1);
    let enough = s.params.newcomer_week_heats.max(1);
    let seat_rake = add(add(burned, places), stakers) / table.seats.len() as Amount;
    // What the bot pool itself won or lost at this table, and so what each other seat lost to
    // the pool or won from it. A house seat being at the table does not show where a seat's
    // loss went: one account can lose to another beside it. Only the part of a seat's loss that
    // ended in the pool counts toward a repayment from the pool, so that the pool never repays
    // more than it took (GDD 9.3, "Paid back to accounts that have lost net"; the attribution
    // is this lane's, after a security review).
    let (mut house_in, mut house_out, mut lost, mut won) = (0, 0, 0, 0);
    for (seat, paid) in table.seats.iter().zip(split) {
        if seat.payee == Payee::Bots {
            house_in = add(house_in, table.buy_in);
            house_out = add(house_out, *paid);
        } else {
            lost = add(lost, table.buy_in.saturating_sub(*paid));
            won = add(won, paid.saturating_sub(table.buy_in));
        }
    }
    let (pool_won, pool_lost) = (
        house_out.saturating_sub(house_in).min(lost),
        house_in.saturating_sub(house_out).min(won),
    );
    for (seat, paid) in table.seats.iter().zip(split) {
        let Some(who) = earner(s, seat.payee) else {
            continue;
        };
        if !fault && table.kind != TableKind::Room {
            // Who played today, and what each has put in and taken out at public tables: what the
            // rule that pays the bot pool's excess to players reads (GDD 9.3; decision 69).
            let played = s.revenue.played_today.get(&who).copied().unwrap_or(0);
            s.revenue
                .played_today
                .insert(who, add(played, table.buy_in));
            // This seat's share of what the pool won, by its share of the seats' losses; or
            // of what the pool lost, by its share of the seats' winnings.
            let to_pool =
                crate::rules::share_of(pool_won, table.buy_in.saturating_sub(*paid), lost);
            let from_pool =
                crate::rules::share_of(pool_lost, paid.saturating_sub(table.buy_in), won);
            if to_pool > 0 || from_pool > 0 {
                let account = s.account(who);
                account.lost_to_pool = add(account.lost_to_pool, to_pool);
                account.won_from_pool = add(account.won_from_pool, from_pool);
            }
        }
        let account = s.account(who);
        if !fault && table.kind != TableKind::Room && account.active_day == 0 {
            account.active_day = today;
        }
        if !fault && table.kind == TableKind::Batched {
            account.credits = add(account.credits, table.buy_in);
            account.rake_paid = add(account.rake_paid, seat_rake);
            let weeks = crate::rules::weeks_played(account.play_weeks, account.play_week, week);
            if account.play_week != week {
                account.week_heats = 0;
            }
            account.week_heats = account.week_heats.saturating_add(1);
            account.play_week = week;
            account.play_weeks = weeks | (account.week_heats >= enough) as u8;
        }
    }
    for (seat, amount) in table.seats.iter().zip(split) {
        pay(s, seat.payee, *amount, (seat.fresh, table.buy_in), effects);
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
    loop {
        let oldest = s.tables.iter().next().map(|(id, t)| (*id, t.opened_ms));
        match oldest {
            Some((id, opened_ms))
                if s.time_ms - opened_ms.min(s.time_ms) > s.params.table_max_ms =>
            {
                return_table(s, id, Returned::TooOld, effects)
            }
            _ => break,
        }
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
