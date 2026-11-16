//! The social layer's money (`docs/design/CASINO-WORLD.md` section 7 on `lane/casino-design`;
//! `docs/build/HOUSE-API.md`, "The social layer").
//!
//! - **An account's casino day.** Every settled book adds its stake, what it returned and its
//!   expected cost C to its account's tally for the day (`DayTally`): the account's net result
//!   against the house and the EDGE it earned since the last daily close, by proven read. A tally
//!   of an earlier day counts as zero, so every tally clears at each close. Jackpot pools and their
//!   feeds are not the house's and are not counted; tournaments are not counted at all.
//! - **The Hearth.** Any account may give it ordinary MINE (`HearthGive`). An account may take
//!   from it (`HearthTake`) only while it is down against the house on the day by more than the
//!   expected cost it paid, and then at most
//!
//!   `min(C paid today, net loss today - C paid today) - taken today`,
//!
//!   in whole units (C rounded up where it is subtracted), and never more than the Hearth holds;
//!   arrival order decides who is served first. Gifts are not aimed: the Hearth is one pool. Only
//!   bad luck counts: a loss of exactly C is what the books were expected to cost, so a book (or a
//!   day of books) that covers every outcome, and so always loses exactly C, takes nothing.
//! - **Why farming it loses.** C is the house's exact expected take on an account's books, so for
//!   any strategy over any number of accounts, the expected result of every account's books is
//!   `-C`, and no account ever takes more than its C. A take of its whole C needs a loss of at
//!   least 2C, so an account that took its whole C every day would lose at least 2C every day,
//!   against an expected loss of C: impossible for C > 0. So every account's expected result with
//!   every take it could make is below zero, and a group's is the sum of its accounts'. A hedged
//!   pair pays the house two Cs and takes back at most one in expectation of a win; a full cover
//!   loses exactly C and takes nothing; many accounts divide the same bound and add nothing.
//! - **Kinds.** Only ordinary MINE is given, and a take pays ordinary MINE: a take needs a loss of
//!   ordinary MINE to the house first (only ordinary MINE plays the casino), so no restricted MINE
//!   becomes ordinary through it.

use crate::effect::{Effect, Refusal};
use crate::num::{add, Amount};
use crate::state::{DayTally, State};
use crate::types::AccountId;

/// An account's tally for the chain's day now: zero for an account whose last book settled on
/// an earlier day.
pub fn today(s: &State, who: &AccountId) -> DayTally {
    tally_on(s.house_days.get(who), s.day)
}

/// A stored tally as it counts on `day`: itself, or zero on any other day.
pub fn tally_on(t: Option<&DayTally>, day: u64) -> DayTally {
    match t {
        Some(t) if t.day == day => *t,
        _ => DayTally {
            day,
            ..DayTally::default()
        },
    }
}

/// What a tally may still take from the Hearth: nothing unless the account is down on the day by
/// more than its C, then `min(C, loss - C) - taken`, with C rounded up where it is subtracted.
pub fn due(t: &DayTally) -> Amount {
    let loss = t.staked.saturating_sub(t.returned);
    let c_up = add(t.cost, u128::from(t.cost_frac > 0));
    let bad_luck = loss.saturating_sub(c_up);
    t.cost.min(bad_luck).saturating_sub(t.taken)
}

/// A settled book is counted in its account's day.
pub(crate) fn count(
    s: &mut State,
    who: AccountId,
    stake: Amount,
    returned: Amount,
    cost: Amount,
    cost_frac: u128,
) {
    let t = counted(today(s, &who), stake, returned, cost, cost_frac);
    s.house_days.insert(who, t);
}

/// A tally with one more settled book counted in it (`count`, and `check_block`'s replay of a
/// block's settles in order).
pub fn counted(
    mut t: DayTally,
    stake: Amount,
    returned: Amount,
    cost: Amount,
    cost_frac: u128,
) -> DayTally {
    t.staked = add(t.staked, stake);
    t.returned = add(t.returned, returned);
    let frac = t.cost_frac + cost_frac;
    t.cost = add(add(t.cost, cost), frac / crate::house::SCALE);
    t.cost_frac = frac % crate::house::SCALE;
    t
}

fn may_use(s: &State, who: &AccountId) -> Result<(), Refusal> {
    // The project's keys and a delegated key move no MINE here (invariant 9).
    if s.is_project_key(who) || s.sessions.contains_key(who) {
        return Err(Refusal::NotAllowed);
    }
    Ok(())
}

/// An account gives ordinary MINE to the Hearth.
pub(crate) fn give(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    may_use(s, &who)?;
    s.debit(who, amount)?;
    s.hearth.balance = add(s.hearth.balance, amount);
    s.hearth.given = add(s.hearth.given, amount);
    s.hearth.gifts += 1;
    fx.push(Effect::HearthGiven {
        account: who,
        amount,
    });
    Ok(())
}

/// An account that is down on the day takes what it may from the Hearth, as ordinary MINE.
pub(crate) fn take(s: &mut State, who: AccountId, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    may_use(s, &who)?;
    let mut t = today(s, &who);
    let amount = due(&t).min(s.hearth.balance);
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    t.taken = add(t.taken, amount);
    s.house_days.insert(who, t);
    s.hearth.balance -= amount;
    s.hearth.taken = add(s.hearth.taken, amount);
    s.hearth.takes += 1;
    s.credit(who, amount);
    // What the Hearth hands back cancels as much of the day's pending EDGE: the MINE came back,
    // so the EDGE its expected cost earned does not also stand (the money path review, finding 3).
    let edge = crate::house::cancel_today(s, who, amount);
    fx.push(Effect::HearthTaken {
        account: who,
        amount,
        edge,
    });
    Ok(())
}
