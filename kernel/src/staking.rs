//! Staking (GDD 9.6, 9.7; invariant 11): no term during incubation, a notice to leave, one window
//! to choose a lock, and from the crossing a lock that counts down and cannot be shortened.

use crate::effect::Refusal;
use crate::num::{add, part, Amount};
use crate::state::{Stake, State};
use crate::types::AccountId;

/// Stakes MINE from an account's balance.
pub(crate) fn stake(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    months: u8,
) -> Result<(), Refusal> {
    if !s.opened.staking {
        return Err(Refusal::StakingShut);
    }
    // MINE in a rule-bound account cannot be staked: nothing signs for it. The project's service
    // keys are held to the same rule.
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let was = s.stakes.get(&who).copied().unwrap_or_default();
    let mut next = was;
    let end = s.day.saturating_add(months as u64 * s.params.month_days);
    if !s.ending.done {
        // During incubation a stake has no term. In the window it may name the one it will carry.
        if months > 0 {
            if !s.in_window() {
                return Err(Refusal::BadTerm);
            }
            if months < was.months {
                return Err(Refusal::LockShortened);
            }
            next.months = months;
        }
    } else if was.staked > 0 {
        // Adding to a lock keeps its end, or moves it later.
        if months > 0 {
            if end < was.lock_end_day {
                return Err(Refusal::LockShortened);
            }
            next.months = months;
            next.lock_end_day = end;
        }
    } else {
        // After the crossing a new stake needs a term.
        if months == 0 {
            return Err(Refusal::BadTerm);
        }
        next.months = months;
        next.lock_end_day = end;
    }
    let bound = s.take_for_stake(who, amount)?;
    let today = s.day + 1;
    let account = s.account(who);
    if account.active_day == 0 {
        account.active_day = today;
    }
    next.staked = add(next.staked, amount);
    next.bound = add(next.bound, bound);
    s.stakes.insert(who, next);
    Ok(())
}

/// Stakes by a standing instruction, with the term the instruction carries where one is needed.
pub(crate) fn stake_by_rule(s: &mut State, who: AccountId, amount: Amount) -> Result<(), Refusal> {
    let carried = s
        .accounts
        .get(&who)
        .map_or(0, |a| a.instructions.stake_months);
    let has_stake = s.stakes.get(&who).is_some_and(|x| x.staked > 0);
    let months = if s.ending.done {
        if has_stake {
            0
        } else {
            carried
        }
    } else if s.in_window() && carried >= s.stakes.get(&who).map_or(0, |x| x.months) {
        carried
    } else {
        0
    };
    stake(s, who, amount, months)
}

/// Gives notice on part of a stake. It earns nothing while it leaves.
pub(crate) fn unstake(s: &mut State, who: AccountId, amount: Amount) -> Result<(), Refusal> {
    if s.ending.done {
        return Err(Refusal::Locked);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let leave_day = s.day.saturating_add(s.params.notice_days);
    let stake = s.stakes.get_mut(&who).ok_or(Refusal::NoStake)?;
    if stake.staked < amount {
        return Err(Refusal::NoStake);
    }
    stake.staked -= amount;
    stake.leaving = add(stake.leaving, amount);
    stake.leave_day = stake.leave_day.max(leave_day);
    Ok(())
}

/// In the window, chooses the term the stake is locked for at the crossing.
pub(crate) fn choose_term(s: &mut State, who: AccountId, months: u8) -> Result<(), Refusal> {
    if s.ending.done || !s.in_window() {
        return Err(Refusal::NotInWindow);
    }
    if months == 0 || months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let stake = s.stakes.get_mut(&who).ok_or(Refusal::NoStake)?;
    if stake.staked == 0 {
        return Err(Refusal::NoStake);
    }
    if months < stake.months {
        return Err(Refusal::LockShortened);
    }
    stake.months = months;
    Ok(())
}

/// After the crossing, extends a lock to `months` from today. A lock cannot be shortened.
pub(crate) fn extend(s: &mut State, who: AccountId, months: u8) -> Result<(), Refusal> {
    if !s.ending.done || months == 0 || months > s.params.max_months {
        return Err(Refusal::BadTerm);
    }
    let end = s.day.saturating_add(months as u64 * s.params.month_days);
    let stake = s.stakes.get_mut(&who).ok_or(Refusal::NoStake)?;
    if stake.staked == 0 {
        return Err(Refusal::NoStake);
    }
    if end < stake.lock_end_day {
        return Err(Refusal::LockShortened);
    }
    stake.months = months;
    stake.lock_end_day = end;
    Ok(())
}

/// A stake's weight today (GDD 9.6): MINE staked, times the play boost, times the months left on
/// its lock once locks run. The boost is 1 plus credits over stake, capped, so the boosted stake
/// is the stake plus the smaller of the credits and the cap: no division.
pub fn weight(s: &State, who: &AccountId, stake: &Stake) -> Amount {
    let credits = s.accounts.get(who).map_or(0, |a| a.credits);
    let boosted = add(
        stake.staked,
        credits.min(part(stake.staked, s.params.boost_extra_bps)),
    );
    if !s.ending.done {
        return boosted;
    }
    let days_left = stake.lock_end_day.saturating_sub(s.day);
    let months_left = days_left
        .div_ceil(s.params.month_days)
        .clamp(1, s.params.max_months as u64);
    boosted.saturating_mul(months_left as Amount)
}

/// At the start of a day: returns stakes whose notice has run, and locks that have ended.
pub(crate) fn release_due(s: &mut State) {
    let (day, done) = (s.day, s.ending.done);
    let mut out: Vec<(AccountId, Amount, Amount)> = Vec::new();
    for (id, stake) in s.stakes.iter_mut() {
        if stake.leaving > 0 && day >= stake.leave_day {
            let amount = core::mem::take(&mut stake.leaving);
            out.push((*id, amount, leave(stake, amount)));
        }
        if done && stake.staked > 0 && day >= stake.lock_end_day {
            let amount = core::mem::take(&mut stake.staked);
            out.push((*id, amount, leave(stake, amount)));
        }
    }
    s.stakes
        .retain(|_, stake| stake.staked > 0 || stake.leaving > 0);
    give_back(s, out);
}

/// The part of `amount` leaving a stake that goes back as bound mined MINE: a stake earns but
/// does not free (GDD 9.1, proposed). The bound part leaves first.
fn leave(stake: &mut Stake, amount: Amount) -> Amount {
    let bound = stake.bound.min(amount);
    stake.bound -= bound;
    bound
}

/// Returns what left stakes to their accounts: (account, amount, the bound part of it).
fn give_back(s: &mut State, out: Vec<(AccountId, Amount, Amount)>) {
    for (id, amount, bound) in out {
        s.credit(id, amount - bound);
        s.credit_mined(id, bound);
    }
}

/// At the crossing: chosen terms begin to count down, and a stake whose owner chose nothing leaves.
pub(crate) fn crossing(s: &mut State) {
    let (day, month_days) = (s.day, s.params.month_days);
    let mut out: Vec<(AccountId, Amount, Amount)> = Vec::new();
    for (id, stake) in s.stakes.iter_mut() {
        if stake.months == 0 {
            if stake.staked > 0 {
                let amount = core::mem::take(&mut stake.staked);
                out.push((*id, amount, leave(stake, amount)));
            }
        } else {
            stake.lock_end_day = day.saturating_add(stake.months as u64 * month_days);
        }
    }
    s.stakes
        .retain(|_, stake| stake.staked > 0 || stake.leaving > 0);
    give_back(s, out);
}
