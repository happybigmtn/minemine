//! Held buy-ins, table pools and their division, session keys and mandates (GDD 9.3, 10.7
//! invariants 5 to 9). The table layer decides who sits where and how a pool is divided; the kernel
//! holds the money and checks that every division adds up.

use crate::effect::{Effect, Refusal, Returned};
use crate::instruct;
use crate::num::{add, part, Amount};
use crate::rules::{divide, divide_pool, rake_of, Division};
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
        // A grant's bound MINE can only become a buy-in at the lowest tier's public tables
        // (invariant 4).
        let bound = if kind == TableKind::Lowest {
            account.bound.min(buy_in)
        } else {
            0
        };
        // The rest is ordinary MINE, mined MINE among it, at any table, a private room as well
        // (decision 150): checked first, then unchecked as far as the account may have it in
        // play (`State::debit`, decision 75).
        crate::ledger::spendable_unchecked(account, buy_in - bound)?;
        count_enter(s, signer)?;
        s.debit(signer, buy_in - bound)?;
        s.account(signer).bound -= bound;
        Hold {
            payee: Payee::Account(signer),
            amount: buy_in,
            bound,
        }
    };
    s.holds.insert((lobby, signer), hold);
    Ok(())
}

/// Returns a held buy-in to where it came from, in full: a grant's bound part as bound MINE, the
/// rest as ordinary MINE. Unchecked MINE that went into it stays counted in play until its hour
/// is final (`Account::in_play`), so a return frees nothing a void could not reach.
fn give_back(s: &mut State, payee: Payee, amount: Amount, bound: Amount) {
    match payee {
        Payee::Account(id) => {
            let epoch = s.epoch;
            let account = s.account(id);
            account.receive(epoch, amount - bound);
            account.bound = add(account.bound, bound);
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
            give_back(s, hold.payee, hold.amount, hold.bound);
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
#[allow(clippy::too_many_arguments)]
pub(crate) fn open(
    s: &mut State,
    table: TableId,
    game: GameId,
    lobby: Lobby,
    seats: &[AccountId],
    refundable: bool,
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
    if s.params.table_symmetric_stack {
        for key in seats {
            if s.holds.get(&(lobby, *key)).is_some_and(|h| h.amount != buy_in) {
                return Err(Refusal::BadSeats);
            }
        }
    }
    if s.params.table_blind_seating {
        let mut seen_earners = Vec::with_capacity(seats.len());
        for key in seats {
            if let Some(hold) = s.holds.get(&(lobby, *key)) {
                if let Some(who) = earner(s, hold.payee) {
                    if seen_earners.contains(&who) {
                        return Err(Refusal::BadSeats);
                    }
                    seen_earners.push(who);
                }
            }
        }
    }
    // Non-refundable pot-settled tables (poker, D-224 K5) never admit bound MINE: chip-dumping
    // across a private-info pot game would launder non-transferable bound grants into liquid MINE.
    if !refundable {
        for key in seats {
            if s.holds.get(&(lobby, *key)).is_some_and(|h| h.bound > 0) {
                return Err(Refusal::BadSeats);
            }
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
            refundable,
        },
    );
    s.next_table = table.0 + 1;
    Ok(())
}

/// Returns every buy-in of a table in full and removes it. A non-refundable table (poker) is
/// never returned: its only way out is `SettlePot`, emitted from the game's own resolution.
pub(crate) fn return_table(s: &mut State, id: TableId, why: Returned, effects: &mut Vec<Effect>) {
    if s.tables.get(&id).is_some_and(|t| !t.refundable) {
        return;
    }
    if let Some(table) = s.tables.remove(&id) {
        for seat in &table.seats {
            give_back(s, seat.payee, table.buy_in, seat.bound);
        }
        effects.push(Effect::TableReturned {
            table: id,
            pool: table.pool,
            why,
        });
        crate::odds_book::on_table_returned(s, id, effects);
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

/// `ceil(a * b / d)` without losing the 256-bit intermediate product (Fable V4.2 R16).
fn ceil_mul_div(a: Amount, b: Amount, d: Amount) -> Amount {
    if a == 0 || b == 0 || d == 0 {
        return 0;
    }
    let floor = crate::num::mul_div(a, b, d);
    if crate::num::cmp_products(floor, d, a, b) == core::cmp::Ordering::Less {
        floor.saturating_add(1)
    } else {
        floor
    }
}

/// Pays one seat its part of the pool, crediting `bound_amount` strictly into `bound` MINE and
/// the remainder as ordinary MINE (Fable V4.2 R16: eliminates bound-MINE laundering across
/// refundable tables while preserving exact `total_mine` conservation).
fn pay(
    s: &mut State,
    payee: Payee,
    amount: Amount,
    bound_amount: Amount,
    effects: &mut Vec<Effect>,
) {
    let bound_part = bound_amount.min(amount);
    let ordinary_part = amount - bound_part;
    match payee {
        Payee::Account(id) => {
            if bound_part > 0 {
                let account = s.account(id);
                account.bound = add(account.bound, bound_part);
            }
            if ordinary_part > 0 {
                // What a table pays is ordinary MINE, at once, whatever the buy-in was (decision 150).
                // A debt for a voided hour is paid from it first (decision 68).
                // What pays it is destroyed: it stands for the MINE that got away.
                let free = s.credit_winnings(id, ordinary_part);
                instruct::mine_arrived(s, id, free, false, effects);
            }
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
            if bound_part > 0 {
                let account = s.account(owner);
                account.bound = add(account.bound, bound_part);
            }
            if ordinary_part > 0 {
                let free = s.credit_winnings(owner, ordinary_part);
                instruct::mine_arrived(s, owner, free, false, effects);
            }
        }
        // A mandate's ordinary winnings return to its escrow; bound winnings go to owner's bound.
        Payee::Mandate(key) => match s.sessions.get_mut(&key) {
            Some(session) => {
                let owner = session.owner;
                session.escrow = add(session.escrow, ordinary_part);
                session.open = session.open.saturating_sub(1);
                if bound_part > 0 {
                    let account = s.account(owner);
                    account.bound = add(account.bound, bound_part);
                }
            }
            None => {
                if bound_part > 0 {
                    let account = s.account(key);
                    account.bound = add(account.bound, bound_part);
                }
                if ordinary_part > 0 {
                    s.credit(key, ordinary_part);
                }
            }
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
    if !table.refundable {
        // A non-refundable table resolves only through `SettlePot` — an ordinary heat-end or
        // standings division can never pay it (the `fault` path checks this before it calls
        // here; `return_table` and `sweep` already skip it).
        return Err(Refusal::NotAllowed);
    }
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
    let mut distinct_humans = Vec::with_capacity(table.seats.len());
    let mut all_distinct_humans = Vec::with_capacity(table.seats.len());
    for seat in &table.seats {
        if let Some(who) = earner(s, seat.payee) {
            if !all_distinct_humans.contains(&who) {
                all_distinct_humans.push(who);
            }
            if seat.bound == 0 && !distinct_humans.contains(&who) {
                distinct_humans.push(who);
            }
        }
    }
    let bot_only = table.seats.iter().all(|s| s.payee == Payee::Bots);
    let eligible_for_credits = !bot_only && distinct_humans.len() >= 2;
    let pot_unlock_epochs = s.params.faucet_pot_unlock_epochs;
    let zero_faucet_mint = s.params.faucet_zero_product_mint;
    for (seat, paid) in table.seats.iter().zip(split) {
        let Some(who) = earner(s, seat.payee) else {
            continue;
        };
        let seat_loss = table.buy_in.saturating_sub(*paid);
        // Fable V4.2 R16: only count a loss toward `verified_losses` (faucet refill unlock) when
        // at least 2 distinct ordinary-MINE human seats sat at the table.
        if seat_loss > 0 && distinct_humans.len() >= 2 {
            let account = s.account(who);
            account.verified_losses = add(account.verified_losses, seat_loss);
        }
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
        if !fault && table.kind == TableKind::Batched && eligible_for_credits && seat.bound == 0 {
            s.touch_credits(who);
            let account = s.account(who);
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
    let total_bound_lost: Amount = table
        .seats
        .iter()
        .zip(split)
        .map(|(seat, &amt)| seat.bound.min(table.buy_in.saturating_sub(amt)))
        .fold(0, add);
    let total_profit: Amount = split
        .iter()
        .map(|&amt| amt.saturating_sub(table.buy_in))
        .fold(0, add);
    for (seat, amount) in table.seats.iter().zip(split) {
        let keep_bound = seat.bound > 0
            && pot_unlock_epochs > 0
            && earner(s, seat.payee).is_some_and(|w| {
                s.accounts
                    .get(&w)
                    .is_none_or(|a| a.checked_mining_epochs < pot_unlock_epochs)
            });
        let bound_part = if keep_bound {
            *amount
        } else {
            let profit = amount.saturating_sub(table.buy_in);
            if profit > 0 && total_bound_lost > 0 && total_profit > 0 {
                ceil_mul_div(profit, total_bound_lost, total_profit).min(profit)
            } else {
                0
            }
        };
        pay(s, seat.payee, *amount, bound_part, effects);
    }
    let bound_stake: Amount = table.seats.iter().map(|seat| seat.bound).fold(0, add);
    let (emit_burned, emit_stakers) = if s.params.fee_router_enabled {
        let total_stakers = add(add(stakers, burned), dust);
        if zero_faucet_mint && (bot_only || all_distinct_humans.len() < 2) {
            crate::graduation::route_bound_fee(s, total_stakers, effects)?;
        } else if zero_faucet_mint && bound_stake > 0 {
            // Fable V4.2 R11: route ONLY the pro-rata share of rake attributable to bound-MINE
            // seats to `veMINE`; ordinary-MINE seats route normally through RAKE `fee_router`.
            let bound_rake = if bound_stake >= pool {
                total_stakers
            } else {
                crate::num::mul_div(total_stakers, bound_stake, pool)
            };
            let ordinary_rake = total_stakers - bound_rake;
            if bound_rake > 0 {
                crate::graduation::route_bound_fee(s, bound_rake, effects)?;
            }
            if ordinary_rake > 0 {
                crate::fee_router::route(
                    s,
                    crate::types::StakeToken::Rake,
                    ordinary_rake,
                    effects,
                )?;
            }
        } else {
            crate::fee_router::route(s, crate::types::StakeToken::Rake, total_stakers, effects)?;
        }
        s.rule_add(RuleAccount::Places, places);
        (0, total_stakers)
    } else {
        s.burn(add(burned, dust));
        s.rule_add(RuleAccount::Places, places);
        s.revenue.mine_today = add(s.revenue.mine_today, stakers);
        (add(burned, dust), stakers)
    };
    effects.push(Effect::TablePaid {
        table: id,
        pool,
        paid,
        burned: emit_burned,
        places,
        stakers: emit_stakers,
        fault,
    });
    crate::odds_book::on_table_settled(s, id, split, effects);
    Ok(())
}

/// A poker hand's terminal settlement (POKER-HEADSUP §6): the pool is divided as the game says,
/// the rake charged on `pot` — the chips that changed hands — not on the whole pool.
///
/// The kernel checks the same one thing as at any table: the division, with the rake on `pot`,
/// is exactly the pool (`divide`); `pot` never exceeds the pool; `rake_by_seat` names seats by
/// position and sums exactly to the charged rake — the seat's own record of rake paid
/// (`account.rake_paid`). A second settlement finds `NoSuchTable`, as `Settle` does.
pub(crate) fn settle_pot(
    s: &mut State,
    id: TableId,
    pot: Amount,
    split: &[Amount],
    rake_by_seat: &[Amount],
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let table = s.tables.get(&id).ok_or(Refusal::NoSuchTable)?;
    if split.len() != table.seats.len()
        || rake_by_seat.len() != table.seats.len()
        || pot > table.pool
    {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    let pool = table.pool;
    let p = &s.params;
    let rake = rake_of(pot, p.rake_burn_bps, p.rake_places_bps, p.rake_stakers_bps);
    let Division {
        paid,
        burned,
        dust,
        places,
        stakers,
    } = divide(pool, rake, split, p.dust_per_seat)?;
    let taken = add(add(burned, places), stakers);
    if rake_by_seat
        .iter()
        .try_fold(0u128, |s, r| s.checked_add(*r))
        != Some(taken)
    {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    let table = match s.tables.remove(&id) {
        Some(table) => table,
        None => return Err(Refusal::NoSuchTable),
    };
    let (week, today) = (s.day / 7, s.day + 1);
    let enough = s.params.newcomer_week_heats.max(1);
    // As at `settle`: what the bot pool itself won or lost, and the attribution ledger a kept
    // newcomer reads, written the same way so a poker table counts like any other.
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
    let mut distinct_humans = Vec::with_capacity(table.seats.len());
    let mut all_distinct_humans = Vec::with_capacity(table.seats.len());
    for seat in &table.seats {
        if let Some(who) = earner(s, seat.payee) {
            if !all_distinct_humans.contains(&who) {
                all_distinct_humans.push(who);
            }
            if seat.bound == 0 && !distinct_humans.contains(&who) {
                distinct_humans.push(who);
            }
        }
    }
    let bot_only = table.seats.iter().all(|s| s.payee == Payee::Bots);
    let eligible_for_credits = !bot_only && distinct_humans.len() >= 2;
    let pot_unlock_epochs = s.params.faucet_pot_unlock_epochs;
    let zero_faucet_mint = s.params.faucet_zero_product_mint;
    for ((seat, paid), rake_paid) in table.seats.iter().zip(split).zip(rake_by_seat) {
        let Some(who) = earner(s, seat.payee) else {
            continue;
        };
        let seat_loss = table.buy_in.saturating_sub(*paid);
        // Fable V4.2 R16: only count a loss toward `verified_losses` when at least 2 distinct
        // ordinary-MINE human seats sat at the table.
        if seat_loss > 0 && distinct_humans.len() >= 2 {
            let account = s.account(who);
            account.verified_losses = add(account.verified_losses, seat_loss);
        }
        if table.kind != TableKind::Room {
            let played = s.revenue.played_today.get(&who).copied().unwrap_or(0);
            s.revenue
                .played_today
                .insert(who, add(played, table.buy_in));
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
        if table.kind != TableKind::Room && account.active_day == 0 {
            account.active_day = today;
        }
        // The seat's own record of rake actually paid: only awarded when human & non-collusive.
        if eligible_for_credits && seat.bound == 0 {
            account.rake_paid = add(account.rake_paid, *rake_paid);
        }
        if table.kind == TableKind::Batched && eligible_for_credits && seat.bound == 0 {
            s.touch_credits(who);
            let account = s.account(who);
            account.credits = add(account.credits, table.buy_in);
            let weeks = crate::rules::weeks_played(account.play_weeks, account.play_week, week);
            if account.play_week != week {
                account.week_heats = 0;
            }
            account.week_heats = account.week_heats.saturating_add(1);
            account.play_week = week;
            account.play_weeks = weeks | (account.week_heats >= enough) as u8;
        }
    }
    let total_bound_lost: Amount = table
        .seats
        .iter()
        .zip(split)
        .map(|(seat, &amt)| seat.bound.min(table.buy_in.saturating_sub(amt)))
        .fold(0, add);
    let total_profit: Amount = split
        .iter()
        .map(|&amt| amt.saturating_sub(table.buy_in))
        .fold(0, add);
    for (seat, amount) in table.seats.iter().zip(split) {
        let keep_bound = seat.bound > 0
            && pot_unlock_epochs > 0
            && earner(s, seat.payee).is_some_and(|w| {
                s.accounts
                    .get(&w)
                    .is_none_or(|a| a.checked_mining_epochs < pot_unlock_epochs)
            });
        let bound_part = if keep_bound {
            *amount
        } else {
            let profit = amount.saturating_sub(table.buy_in);
            if profit > 0 && total_bound_lost > 0 && total_profit > 0 {
                ceil_mul_div(profit, total_bound_lost, total_profit).min(profit)
            } else {
                0
            }
        };
        pay(s, seat.payee, *amount, bound_part, effects);
    }
    let bound_stake: Amount = table.seats.iter().map(|seat| seat.bound).fold(0, add);
    let (emit_burned, emit_stakers) = if s.params.fee_router_enabled {
        let total_stakers = add(add(stakers, burned), dust);
        if zero_faucet_mint && (bot_only || all_distinct_humans.len() < 2) {
            crate::graduation::route_bound_fee(s, total_stakers, effects)?;
        } else if zero_faucet_mint && bound_stake > 0 {
            // Fable V4.2 R11: route ONLY the pro-rata share of rake attributable to bound-MINE
            // seats to `veMINE`; ordinary-MINE seats route normally through RAKE `fee_router`.
            let bound_rake = if bound_stake >= pool {
                total_stakers
            } else {
                crate::num::mul_div(total_stakers, bound_stake, pool)
            };
            let ordinary_rake = total_stakers - bound_rake;
            if bound_rake > 0 {
                crate::graduation::route_bound_fee(s, bound_rake, effects)?;
            }
            if ordinary_rake > 0 {
                crate::fee_router::route(
                    s,
                    crate::types::StakeToken::Rake,
                    ordinary_rake,
                    effects,
                )?;
            }
        } else {
            crate::fee_router::route(s, crate::types::StakeToken::Rake, total_stakers, effects)?;
        }
        s.rule_add(RuleAccount::Places, places);
        (0, total_stakers)
    } else {
        s.burn(add(burned, dust));
        s.rule_add(RuleAccount::Places, places);
        s.revenue.mine_today = add(s.revenue.mine_today, stakers);
        (add(burned, dust), stakers)
    };
    effects.push(Effect::PotPaid {
        table: id,
        pool,
        pot,
        paid,
        burned: emit_burned,
        places,
        stakers: emit_stakers,
        rake_by_seat: rake_by_seat.to_vec(),
    });
    crate::odds_book::on_table_settled(s, id, split, effects);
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
    let table = s.tables.get(&id).ok_or(Refusal::NoSuchTable)?;
    let (game, refundable) = (table.game, table.refundable);
    match standings {
        Some(split) => {
            if !refundable {
                // A non-refundable table resolves only through `SettlePot`; a fault split by
                // place can never name it.
                return Err(Refusal::NotAllowed);
            }
            settle(s, id, split, true, effects)?
        }
        None => {
            if !refundable {
                return Err(Refusal::NotAllowed);
            }
            return_table(s, id, Returned::Fault, effects)
        }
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
    // Table numbers rise with time, so the oldest refundable tables come first and the walk
    // stops at the first one young enough. A non-refundable table's only way out is `SettlePot`.
    loop {
        let oldest = s
            .tables
            .iter()
            .find(|(_, t)| t.refundable)
            .map(|(id, t)| (*id, t.opened_ms));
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
    let _ = s.release_storage_deposit(
        crate::state::RSD_KIND_SESSION,
        crate::state::rsd_session_key(key),
    );
    let gain = session.escrow.saturating_sub(session.funded);
    let cut = part(gain, session.agent_bps as u32);
    s.credit(key, cut);
    s.credit(session.owner, session.escrow - cut);
    Ok(())
}
