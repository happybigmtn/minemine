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
//! - **Light left for the close** (`HearthLeave`, `share`). A gift can also be *left*: it waits in
//!   `hearth.left` and at each daily close is shared over the accounts whose tally of that day was
//!   truly against the house. An account qualifies when its day's loss is real — `loss` beyond the
//!   expected cost it paid — and what it may be paid is its [`due`]: `min(C, loss - C) - taken`,
//!   the very bound a take has, so the light left and the takes together never exceed it. Its
//!   share of the pool is weighted by the EDGE it earned that day (its pending units for the day);
//!   the pool is shared by water-filling: every qualifier gets `min(due, lambda x weight)` for the
//!   largest lambda the pool covers, smallest `due / weight` first, so a large weight with a small
//!   due never strands the rest; what no due can take rolls to the next close. A share pays as a
//!   take pays: it counts against the day's `taken`, so `due` stays one bound across takes and
//!   shares, and it cancels as much of the day's EDGE as it pays (`house::cancel_day`, before the
//!   close's own split) — the MINE came back, so the EDGE its expected cost earned does not also
//!   stand, and the top-tier close's return to holders never stands on top of the light. Because
//!   no account's total recovery ever passes its `due`, the farming argument of the take holds:
//!   every account's expected result with every take and every share stays below zero, and a
//!   group's is the sum of its accounts' (`docs/build/SOCIAL-LAYER.md`).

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

/// Maximum stale `house_days` / `house_day_active` entries pruned per close (D-505).
pub const MAX_HOUSE_DAYS_PRUNE_PER_CLOSE: usize = 256;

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
    s.house_day_active.insert((t.day, who));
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

/// The most a day's close may pay an account of the light left: its [`due`], the same bound a
/// take has — at most the expected cost it paid, only for loss beyond it, less what it already
/// took. A book, or a day of books, that covers every outcome loses exactly C and qualifies for
/// nothing.
pub fn light_cap(t: &DayTally) -> Amount {
    due(t)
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

/// An account leaves light for the day's close: ordinary MINE into the pool `share` pays out.
pub(crate) fn leave(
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
    s.hearth.left = add(s.hearth.left, amount);
    s.hearth.left_given = add(s.hearth.left_given, amount);
    fx.push(Effect::HearthLeft {
        account: who,
        amount,
    });
    Ok(())
}

/// The close of `day` shares the light left over the accounts whose tally of `day` was truly
/// against the house (`house::close` calls it for every day it closes, before the close's
/// split: what a share cancels of the day's EDGE never shares what that close pays; and a day
/// the house earned nothing on still shares). A qualifier's weight is the EDGE it earned
/// that day — its pending units for `day`, which a take from the Hearth already cut — and its cap
/// is [`light_cap`]. What no cap can take stays in `hearth.left` for the next close.
pub(crate) fn share(s: &mut State, day: u64, fx: &mut Vec<Effect>) {
    if s.hearth.left > 0 {
        // D-505: iterate ONLY accounts active on `day` via `house_day_active` (zero full scan of `house_days`).
        let active = s.house_day_active.in_range(
            &(day, AccountId([0; 32])),
            &(day, AccountId([0xff; 32])),
            usize::MAX,
        );
        // (account, weight, cap), weight the day's pending EDGE units.
        let mut q: Vec<(AccountId, Amount, Amount)> = Vec::new();
        for (_, a) in active {
            let Some(t) = s.house_days.get(&a) else {
                continue;
            };
            if t.day != day {
                continue;
            }
            let cap = light_cap(t);
            if cap == 0 {
                continue;
            }
            let w = s
                .house_edge
                .get(&a)
                .and_then(|e| e.pending.iter().find(|(d, _)| *d == day))
                .map_or(0, |(_, u)| *u);
            if w > 0 {
                q.push((a, w, cap));
            }
        }
        if !q.is_empty() {
            // Water-filling: `min(cap, lambda x weight)` for the largest lambda the pool covers, the
            // smallest `cap / weight` filled to its cap first. `cap / weight` compared as
            // `cap_a x weight_b` against `cap_b x weight_a` in 256 bits.
            q.sort_by(|x, y| {
                let (h1, l1) = crate::num::mul_wide(x.2, y.1);
                let (h2, l2) = crate::num::mul_wide(y.2, x.1);
                (h1, l1).cmp(&(h2, l2))
            });
            let mut pool = s.hearth.left;
            let mut wsum = q.iter().fold(0u128, |a, e| a.saturating_add(e.1));
            let mut pays: Vec<Amount> = vec![0; q.len()];
            let mut i = 0;
            while i < q.len() && pool > 0 && wsum > 0 {
                let share = {
                    let (hi, lo) = crate::num::mul_wide(pool, q[i].1);
                    crate::num::div_rem_wide(hi, lo, wsum).map_or(0, |(v, _)| v)
                };
                if share >= q[i].2 {
                    pays[i] = q[i].2;
                    pool = pool.saturating_sub(q[i].2);
                    wsum = wsum.saturating_sub(q[i].1);
                    i += 1;
                } else {
                    // lambda x weight is below every remaining cap: the rest split it pro rata.
                    for (j, p) in pays.iter_mut().enumerate().skip(i) {
                        let (hi, lo) = crate::num::mul_wide(pool, q[j].1);
                        *p = crate::num::div_rem_wide(hi, lo, wsum)
                            .map_or(0, |(v, _)| v)
                            .min(q[j].2);
                    }
                    break;
                }
            }
            for ((a, _, _), p) in q.iter().zip(pays) {
                if p == 0 {
                    continue;
                }
                s.credit(*a, p);
                s.hearth.left = s.hearth.left.saturating_sub(p);
                s.hearth.left_paid = add(s.hearth.left_paid, p);
                // A share is the take's hand-back made by the close: it counts against the day's `due`,
                // one bound over takes and shares, and it cancels as much of the day's EDGE — the MINE
                // came back, so the EDGE its expected cost earned does not also stand (`house::cancel_day`,
                // the money path review, finding 3).
                if let Some(mut t) = s.house_days.get(a).copied() {
                    t.taken = add(t.taken, p);
                    s.house_days.insert(*a, t);
                }
                let edge = crate::house::cancel_day(s, *a, day, p);
                fx.push(Effect::HearthShared {
                    day,
                    account: *a,
                    amount: p,
                    edge,
                });
            }
        }
    }
    // Bounded pruning (`<= 256` per close) of `house_day_active` and stale `house_days` entries
    // strictly older than `s.day.saturating_sub(1)` (and `<= day` so catch-up closes still see
    // their own day before pruning it).
    let prune_before = s.day.saturating_sub(1);
    if prune_before > 0 {
        let max_prune_day = day.min(prune_before - 1);
        let stale = s.house_day_active.first_up_to(
            &(max_prune_day, AccountId([0xff; 32])),
            MAX_HOUSE_DAYS_PRUNE_PER_CLOSE,
        );
        for (old_day, who) in stale {
            s.house_day_active.remove(&(old_day, who));
            if s.house_days
                .get(&who)
                .is_some_and(|t| t.day < prune_before)
            {
                s.house_days.remove(&who);
            }
        }
    }
}
