//! The social layer's money (`docs/design/CASINO-WORLD.md` section 7 on `lane/casino-design`;
//! `docs/build/HOUSE-API.md`, "The social layer").
//!
//! - **An account's casino day.** Every settled book adds its stake, what it returned and its
//!   expected cost C to its account's tally for the day (`DayTally`): the account's net result
//!   against the house and the EDGE it earned since the last daily close, by proven read. A tally
//!   of an earlier day counts as zero, so every tally clears at each close. Jackpot pools and their
//!   feeds are not the house's and are not counted; tournaments are not counted at all.
//! - **The Hearth.** Any account may give it ordinary MINE (`HearthGive`). An account may take
//!   from it (`HearthTake`) only while it is down against the house on the day, and then at most
//!
//!   `min(C paid today, net loss today) - taken today`,
//!
//!   in whole units, and never more than the Hearth holds; arrival order decides who is served
//!   first. Gifts are not aimed: the Hearth is one pool.
//! - **Why farming it loses.** C is the house's exact expected take on an account's books, so for
//!   any strategy over any number of accounts, the expected result of every account's books is
//!   `-C`, and no account ever takes more than its C. So a group's expected result with every take
//!   it could make is at most zero, and below zero unless every one of its accounts ends every day
//!   down by its whole C (in which case each of them ended the day behind anyway). A hedged pair
//!   pays the house two Cs and can take back at most one in expectation of a win; many accounts
//!   divide the same bound and add nothing.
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

/// What a tally may still take from the Hearth: nothing unless the account is down on the day,
/// then `min(C, loss) - taken`.
pub fn due(t: &DayTally) -> Amount {
    if t.returned >= t.staked {
        return 0;
    }
    let loss = t.staked - t.returned;
    t.cost.min(loss).saturating_sub(t.taken)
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
    let mut t = today(s, &who);
    t.staked = add(t.staked, stake);
    t.returned = add(t.returned, returned);
    let frac = t.cost_frac + cost_frac;
    t.cost = add(add(t.cost, cost), frac / crate::house::SCALE);
    t.cost_frac = frac % crate::house::SCALE;
    s.house_days.insert(who, t);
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
    fx.push(Effect::HearthTaken {
        account: who,
        amount,
    });
    Ok(())
}
