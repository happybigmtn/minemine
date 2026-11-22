//! The mint rule (GDD 9.1, 9.2, 9.9; invariants 2, 3 and 15; decisions 66 to 68, 70 and 71).
//!
//! The mining layer (`chain/mining`) decides who did the work. The kernel takes two things from
//! it as inputs and nothing else:
//!
//! - `MinuteShares`: a minute closed, and these accounts did its piece. Each is credited one
//!   equal share of the minute's pool. The share lands at once as ordinary MINE if the account
//!   has passed a check before, and is provisional (unchecked); otherwise it waits for the hour's
//!   check (decision 150: mined MINE is ordinary MINE when it lands).
//! - `HourCheck`: the hour's check, with the accounts that passed. The hour is made final: what
//!   passed is mined by work and the treasury is credited one for one; what did not is void, and
//!   what had landed is taken back from the account's MINE and its later shares.
//!
//! - `FirstCheck`: a new account did the whole piece of the first minute it was credited for, as
//!   the mining layer proved. Its waiting shares land at once and from then on its shares land
//!   as their minutes close; its hour's check still makes them final (decision 138).
//!
//! `MiningClose` is the two together for an hour none of whose minutes has landed.
//! `docs/build/KERNEL.md`, "The interface with the mining layer", writes the contract down.

use crate::effect::{Effect, Refusal};
use crate::input::{FirstCheck, HourCheck, MiningClose, MinuteShares};
use crate::instruct;
use crate::num::{add, mul_div, part, sub, Amount};
use crate::state::{Share, State};
use crate::types::{AccountId, RuleAccount};

/// Whether a key's shares count. The project mines only with its fleet (a pledge the kernel can
/// hold its named keys to), and a stopped fleet mines nothing.
fn counts(s: &State, key: &AccountId) -> bool {
    let keys = &s.params.keys;
    if *key == keys.treasury || *key == keys.faucet_operator || keys.bots.contains(key) {
        return false;
    }
    !(s.mining.fleet_stopped && keys.fleet.contains(key))
}

/// Whether accounts are in strictly rising order, so that none is named twice: one share an
/// account a minute (invariant 3).
fn rising(accounts: &[AccountId]) -> bool {
    accounts.windows(2).all(|pair| pair[0] < pair[1])
}

/// The minutes of an epoch that have landed, as bits.
fn landed(s: &State, epoch: u64) -> u64 {
    s.mining
        .landed
        .iter()
        .find(|(e, _)| *e == epoch)
        .map_or(0, |(_, bits)| *bits)
}

/// Marks a minute of an epoch as landed. The list stays in order of epoch.
fn mark(s: &mut State, epoch: u64, minute: u8) {
    let list = &mut s.mining.landed;
    match list.iter().position(|(e, _)| *e >= epoch) {
        Some(i) if list[i].0 == epoch => list[i].1 |= 1 << minute,
        Some(i) => list.insert(i, (epoch, 1 << minute)),
        None => list.push((epoch, 1 << minute)),
    }
}

/// A minute closed and its shares land (GDD 9.1, "Crediting": no wait; decision 68).
pub(crate) fn minute(
    s: &mut State,
    m: &MinuteShares,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let p = &s.params;
    // Of an hour not yet final, and not of the future.
    if m.epoch < s.mining.next_epoch || m.epoch > s.epoch || m.minute as u32 >= p.minutes {
        return Err(Refusal::BadMinute);
    }
    // A share lands when its minute has closed, and once.
    let into_epoch = (s.time_ms - p.genesis_ms.min(s.time_ms)) % p.epoch_ms;
    let minute_now = into_epoch / (p.epoch_ms / p.minutes as u64).max(1);
    if (m.epoch == s.epoch && m.minute as u64 >= minute_now)
        || landed(s, m.epoch) >> m.minute & 1 == 1
        || !rising(&m.accounts)
    {
        return Err(Refusal::BadMinute);
    }
    land(s, m.epoch, m.minute, &m.accounts, effects);
    Ok(())
}

/// Credits one minute's pool in equal shares to the accounts that did its work.
///
/// A minute nobody mined mints nothing, and neither does the remainder of the division, so supply
/// can only fall short (invariant 2). An account that has passed a check is credited at once, in
/// provisional ordinary MINE; one that has not, and a fleet account, waits for the hour's check
/// (decision 71). A share of an account in debt for a voided hour is kept back first (decision 68,
/// "taken back from ... its later shares").
fn land(s: &mut State, epoch: u64, minute: u8, accounts: &[AccountId], effects: &mut Vec<Effect>) {
    mark(s, epoch, minute);
    let n = accounts.iter().filter(|id| counts(s, id)).count() as Amount;
    if n == 0 {
        return;
    }
    let each = s.params.minute_pool(epoch) / n;
    // The mined total never passes its cap. Each minute's pool is credited once and the schedule's
    // own sum is under the cap (`Params::check`), so this never binds; it is here so that the
    // bound does not rest on that sum.
    let so_far = add(
        add(s.supply.mined, s.supply.unchecked),
        add(s.supply.owed, s.mining.pending),
    );
    if each == 0 || each * n > s.params.mined_cap.saturating_sub(so_far) {
        return;
    }
    // What one account was credited for a minute, toward "a person's day" (GDD 9.3).
    s.ladder.share_sum = add(s.ladder.share_sum, each);
    s.ladder.minutes += 1;
    let (mut landed, mut waiting) = (0, 0);
    for id in accounts {
        if !counts(s, id) {
            continue;
        }
        let fleet = s.params.keys.fleet.contains(id);
        let proven = !fleet
            && s.accounts
                .get(id)
                .is_some_and(|a| a.checked > 0 && a.debt == 0);
        let mut share = s.shares.get(&(epoch, *id)).copied().unwrap_or_default();
        share.minutes += 1;
        if !proven {
            // The share of the hour's first minute that waited: what a first check would prove
            // (decision 138).
            if share.waiting == 0 && share.landed == 0 && share.withheld == 0 {
                share.earliest = each;
            }
            share.waiting = add(share.waiting, each);
            s.mining.pending = add(s.mining.pending, each);
            waiting = add(waiting, each);
            s.shares.insert((epoch, *id), share);
            continue;
        }
        // What lands is unchecked: an instruction to stake it acts when its hour passes.
        let rest = land_in(s, *id, &mut share, each);
        waiting = add(waiting, each - rest);
        landed = add(landed, rest);
        s.shares.insert((epoch, *id), share);
    }
    effects.push(Effect::MinuteLanded {
        epoch,
        minute,
        each,
        shares: n as u32,
        landed,
        waiting,
    });
}

/// Lands `amount` of one of a checked account's shares in it as ordinary MINE, provisional until
/// its hour is final (`Account::fresh`): what it owes for a voided hour is kept back first.
/// Returns what landed. The caller writes the share back.
fn land_in(s: &mut State, id: AccountId, share: &mut Share, amount: Amount) -> Amount {
    let epoch = s.epoch;
    let account = s.account(id);
    let kept_back = amount.min(account.debt);
    account.debt -= kept_back;
    share.withheld = add(share.withheld, kept_back);
    let rest = amount - kept_back;
    if rest > 0 {
        if share.landed == 0 {
            account.open_shares += 1;
        }
        account.receive(epoch, rest);
        account.fresh = add(account.fresh, rest);
        share.landed = add(share.landed, rest);
        s.supply.unchecked = add(s.supply.unchecked, rest);
    }
    rest
}

/// The most minutes an account may have been credited, all waiting, and still have a first
/// check. The first check proves the first of them whole; a second is the one a slow answer lets
/// close before the first check lands. Past this the account waits for its hour's check, as
/// before (decision 71).
pub const FIRST_CHECK_MINUTES: u8 = 2;

/// A new account's first check passed (decision 138): its waiting shares land as a checked
/// account's would have, provisional until their hour's check, which still voids them if it
/// fails. The proven minute's own share counts as checked now, toward what the account may
/// have in play unchecked (decision 75): a second minute credited before it landed is not
/// proven, and its share may be larger. The hour's check counts the rest of the hour.
///
/// Refused, changing nothing, for an account that has passed a check (so never twice), for the
/// fleet's and the project's keys, and for an account with nothing waiting or with more than
/// [`FIRST_CHECK_MINUTES`] minutes credited.
pub(crate) fn first_check(
    s: &mut State,
    f: &FirstCheck,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let id = f.account;
    if !counts(s, &id)
        || s.params.keys.fleet.contains(&id)
        || s.accounts
            .get(&id)
            .is_some_and(|a| a.checked > 0 || a.debt > 0)
    {
        return Err(Refusal::BadFirstCheck);
    }
    // The hours not yet final: from the oldest open to the current one.
    let open: Vec<(u64, Share)> = (s.mining.next_epoch..=s.epoch)
        .filter_map(|e| s.shares.get(&(e, id)).map(|share| (e, *share)))
        .collect();
    let minutes: u32 = open.iter().map(|(_, share)| share.minutes as u32).sum();
    let waiting = open
        .iter()
        .fold(0, |sum: Amount, (_, share)| add(sum, share.waiting));
    if waiting == 0 || minutes > FIRST_CHECK_MINUTES as u32 {
        return Err(Refusal::BadFirstCheck);
    }
    // The proof is of one minute, the first the account claimed: exactly that minute's share is
    // counted as checked, never an unproven second minute's (decision 75 bounds unchecked play
    // by what was checked). It is the earliest open hour's first waiting minute.
    let mut counted = open
        .iter()
        .find(|(_, share)| share.waiting > 0)
        .map_or(0, |(_, share)| share.earliest.min(share.waiting));
    if counted == 0 {
        return Err(Refusal::BadFirstCheck);
    }
    let account = s.account(id);
    account.checked = add(account.checked, counted);
    for (epoch, mut share) in open {
        let amount = core::mem::take(&mut share.waiting);
        if amount == 0 {
            continue;
        }
        s.mining.pending = sub(s.mining.pending, amount);
        let here = counted.min(amount);
        counted -= here;
        share.first = add(share.first, here);
        // Unchecked until its hour passes, when an instruction to stake it acts.
        land_in(s, id, &mut share, amount);
        s.shares.insert((epoch, id), share);
    }
    effects.push(Effect::FirstChecked {
        account: id,
        landed: waiting,
        minutes: minutes as u8,
    });
    Ok(())
}

/// The hour's check: the hour is made final (GDD 9.1, "Crediting"; invariant 3).
pub(crate) fn check(
    s: &mut State,
    c: &HourCheck,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    // At the close of the second hour after the one mined, once, and in order (decision 55).
    let ready = c
        .epoch
        .checked_add(s.params.credit_after_epochs)
        .is_some_and(|e| e <= s.epoch);
    if c.epoch < s.mining.next_epoch || !ready || !rising(&c.passed) {
        return Err(Refusal::BadCheck);
    }
    finalize(s, c.epoch, Some(&c.passed), effects);
    Ok(())
}

/// A whole mining epoch in one item: who did which minutes' work, with every check passed.
pub(crate) fn close(
    s: &mut State,
    c: &MiningClose,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let minutes = s.params.minutes;
    let ready = c
        .epoch
        .checked_add(s.params.credit_after_epochs)
        .is_some_and(|e| e <= s.epoch);
    // An hour whose minutes have begun to land is closed by its check, not by this.
    if c.epoch < s.mining.next_epoch || !ready || landed(s, c.epoch) != 0 {
        return Err(Refusal::BadMiningClose);
    }
    let mask = if minutes >= 64 {
        u64::MAX
    } else {
        (1u64 << minutes) - 1
    };
    for (i, share) in c.shares.iter().enumerate() {
        // One share an account a minute: accounts strictly rise, so none is named twice.
        if share.minutes == 0
            || share.minutes & !mask != 0
            || (i > 0 && c.shares[i - 1].account >= share.account)
        {
            return Err(Refusal::BadMiningClose);
        }
    }
    let mut landings = Vec::new();
    for m in 0..minutes.min(64) as u8 {
        let accounts: Vec<AccountId> = c
            .shares
            .iter()
            .filter(|share| share.minutes >> m & 1 == 1)
            .map(|share| share.account)
            .collect();
        if !accounts.is_empty() {
            land(s, c.epoch, m, &accounts, &mut landings);
        }
    }
    // The hour is reported once, by `Mined`, and what an account's instruction did with its
    // shares of the hour once for the account.
    let from = effects.len();
    for effect in landings {
        let Effect::Instructed {
            account,
            arrived,
            staked,
            swapped,
            sent,
            kept,
        } = effect
        else {
            continue;
        };
        let merged = effects[from..].iter_mut().find_map(|e| match e {
            Effect::Instructed {
                account: a,
                arrived,
                staked,
                swapped,
                sent,
                kept,
            } if *a == account => Some((arrived, staked, swapped, sent, kept)),
            _ => None,
        });
        match merged {
            Some(sums) => {
                *sums.0 = add(*sums.0, arrived);
                *sums.1 = add(*sums.1, staked);
                *sums.2 = add(*sums.2, swapped);
                *sums.3 = add(*sums.3, sent);
                *sums.4 = add(*sums.4, kept);
            }
            None => effects.push(Effect::Instructed {
                account,
                arrived,
                staked,
                swapped,
                sent,
                kept,
            }),
        }
    }
    finalize(s, c.epoch, None, effects);
    Ok(())
}

/// What making an hour final added up to.
#[derive(Default)]
struct Final {
    minted: Amount,
    shares: u64,
    fleet_shares: u64,
    voided: u64,
    taken: Amount,
    owed: Amount,
}

/// Makes `epoch` final, and voids every earlier hour that never had its check: a check that
/// never arrives voids the hour (invariant 3). `passed` names the accounts whose check passed, in
/// rising order; `None` is every account credited in the hour.
fn finalize(s: &mut State, epoch: u64, passed: Option<&[AccountId]>, effects: &mut Vec<Effect>) {
    let due: Vec<(u64, AccountId)> = s
        .shares
        .keys()
        .take_while(|(e, _)| *e <= epoch)
        .copied()
        .collect();
    let mut sum = Final::default();
    for (e, id) in due {
        let Some(share) = s.shares.remove(&(e, id)) else {
            continue;
        };
        let pass = e == epoch && passed.is_none_or(|list| list.binary_search(&id).is_ok());
        settle(s, id, share, pass, &mut sum, effects);
    }
    s.mining.next_epoch = epoch + 1;
    s.mining.landed.retain(|(e, _)| *e > epoch);
    // What passed is mined by work, and the treasury is credited exactly that, at this moment
    // (invariant 15; "treasury is credited only against MINE mined by work").
    let mut builders = 0;
    if sum.minted > 0 {
        s.supply.mined = add(s.supply.mined, sum.minted);
        builders = credit_treasury(s, sum.minted);
        vest_lockstep(s, epoch, effects);
        if !s.mining.fleet_stopped && !s.params.keys.fleet.is_empty() {
            // Accumulate daily valid shares; `day::roll` evaluates the < 5% retirement rule
            // once per UTC day for `fleet_stop_days` consecutive days (D-303).
            s.mining.shares_today = s.mining.shares_today.saturating_add(sum.shares);
            s.mining.fleet_shares_today =
                s.mining.fleet_shares_today.saturating_add(sum.fleet_shares);
        }
    }
    effects.push(Effect::Mined {
        epoch,
        miners: sum.minted,
        treasury: sum.minted,
        builders,
        shares: if sum.minted > 0 { sum.shares } else { 0 },
    });
    if sum.voided > 0 {
        effects.push(Effect::Voided {
            epoch,
            accounts: sum.voided,
            taken: sum.taken,
            owed: sum.owed,
        });
    }
}

/// One account's shares of an hour, as the hour is made final.
fn settle(
    s: &mut State,
    id: AccountId,
    share: Share,
    pass: bool,
    sum: &mut Final,
    effects: &mut Vec<Effect>,
) {
    let fleet = s.params.keys.fleet.contains(&id);
    s.mining.pending = sub(s.mining.pending, share.waiting);
    s.supply.unchecked = sub(s.supply.unchecked, share.landed);
    if pass {
        let all = add(add(share.landed, share.withheld), share.waiting);
        sum.minted = add(sum.minted, all);
        sum.shares += share.minutes as u64;
        // What was kept back was honest work: it pays for what got away.
        s.supply.owed = sub(s.supply.owed, share.withheld);
        if fleet {
            sum.fleet_shares += share.minutes as u64;
            // What the fleet mines is rule-bound: two parts to the faucet, one to the bot pool
            // (GDD 9.2).
            let (faucet_parts, bots_parts) = (
                s.params.fleet_faucet_parts as Amount,
                s.params.fleet_bots_parts as Amount,
            );
            let faucet = mul_div(share.waiting, faucet_parts, faucet_parts + bots_parts);
            s.rule_add(RuleAccount::Faucet, faucet);
            s.rule_add(RuleAccount::Bots, share.waiting - faucet);
        } else if all > 0 {
            // Unchecked MINE is one sum over the account's open hours. What landed in this hour
            // and is still here becomes checked, but only what cannot be another open hour's:
            // what was played is counted as this hour's first, so no MINE a later void must take
            // back becomes checked (where it could be staked, out of that void's reach).
            let others = (s.mining.next_epoch..=s.epoch)
                .filter_map(|e| s.shares.get(&(e, id)))
                .fold(0, |sum: Amount, other| add(sum, other.landed));
            let account = s.account(id);
            // What landed is no longer provisional: it was ordinary MINE already, and is now
            // checked. What is not in the account any more was spent, and is no longer
            // unchecked MINE in play.
            let here = share.landed.min(account.fresh.saturating_sub(others));
            account.fresh -= here;
            account.in_play -= account.in_play.min(share.landed - here);
            // What a first check counted is not counted again.
            account.checked = add(account.checked, sub(all, share.first));
            let credited = if share.waiting > 0 {
                s.credit_mined(id, share.waiting)
            } else {
                0
            };
            // What waited (after any debt payment) and what landed and is still here are checked
            // now: an instruction acts on them once, when the hour is final.
            let arrived = add(credited, here);
            if arrived > 0 {
                instruct::mine_arrived(s, id, arrived, true, effects);
            }
        }
    } else if share.minutes > 0 {
        // Void: what landed is taken back from the account's MINE, its unchecked part first;
        // the rest is owed, and its later shares and winnings pay it. When an account spent
        // unchecked MINE and failed to prove (`short > 0`), it is demoted back to waiting mode
        // (`checked` dropped to what remains in play from any other open epoch, i.e. 0 once none
        // remain) until a full epoch check passes and clears its debt (D-303). An honest miner
        // whose epoch voids with `short == 0` keeps its checked allowance untouched.
        sum.voided += 1;
        if share.landed > 0 || share.withheld > 0 {
            let account = s.account(id);
            let from_fresh = share.landed.min(account.fresh);
            account.fresh -= from_fresh;
            let from_mine = share.landed.min(account.mine);
            account.mine -= from_mine;
            let short = share.landed - from_mine;
            account.in_play -= account.in_play.min(share.landed - from_fresh);
            // What was kept back against an older debt was not earned: the debt stands.
            account.debt = add(account.debt, add(short, share.withheld));
            if short > 0 {
                account.checked = account.in_play;
            }
            s.supply.owed = add(s.supply.owed, short);
            sum.taken = add(sum.taken, share.landed - short);
            sum.owed = add(sum.owed, short);
            s.collect_debt(id);
        }
    }
    if share.landed > 0 {
        let account = s.account(id);
        account.open_shares -= 1;
        if account.open_shares == 0 {
            // No hour of this account is open: nothing it holds is provisional.
            account.fresh = 0;
            account.in_play = 0;
        }
    }
}

/// Credits the treasury one for one with what was mined: the fixed shares pass to the rule-bound
/// accounts and the rest stays with the builders, liquid at once (invariant 15). Returns the
/// builders' part.
fn credit_treasury(s: &mut State, amount: Amount) -> Amount {
    s.supply.treasury_credit = add(s.supply.treasury_credit, amount);
    let shares = s.params.treasury_shares.clone();
    // The shares for funded seats and for project bots are the bot pool's, until it is inside its
    // band: while it is at or over its floor the credit stops and is stored with what is held
    // back (GDD 9.3, 9.9; decision 69; where it is stored is proposed).
    let pool = if crate::payout::band(s)
        .is_some_and(|(floor, _)| s.rule_balance(RuleAccount::Bots) >= floor)
    {
        RuleAccount::HeldBack
    } else {
        RuleAccount::Bots
    };
    let mut left = amount;
    for (account, bps) in [
        (RuleAccount::Places, shares.places),
        (RuleAccount::Bench, shares.bench),
        (pool, shares.funded_seats),
        (RuleAccount::Evidence, shares.evidence),
        (RuleAccount::HeldBack, shares.held_back),
        (RuleAccount::Faucet, shares.faucet),
        (pool, shares.bots),
        (RuleAccount::MarketReserve, shares.market_reserve),
    ] {
        let piece = part(amount, bps);
        s.rule_add(account, piece);
        left = sub(left, piece);
    }
    let treasury = s.params.keys.treasury;
    s.credit(treasury, left);
    left
}

/// Vests the investors' and team's genesis shares in exact lockstep with checked public mining
/// (`supply.mined / mined_cap`, D-304 revised).
///
/// Computes `target = floor(total * supply.mined / mined_cap)` from cumulative checked mining and
/// credits the delta from the unvested rule-bound account (`Investors` / `Team`) into its vested
/// counterpart (`InvestorsVested` / `TeamVested`). Computing from cumulative `mined` carries every
/// integer remainder automatically with zero rounding drift so both groups reach their exact
/// genesis allocation at `mined_cap`. The 10% market-making & liquidity bucket is unvested working
/// capital from genesis and is untouched here.
fn vest_lockstep(s: &mut State, epoch: u64, effects: &mut Vec<Effect>) {
    let cap = s.params.mined_cap;
    if cap == 0 {
        return;
    }
    let mined = s.supply.mined;
    let mut investors = 0;
    let mut team = 0;
    for (total, locked, vested, out) in [
        (
            s.params.investors_mine,
            RuleAccount::Investors,
            RuleAccount::InvestorsVested,
            &mut investors,
        ),
        (
            s.params.team_mine,
            RuleAccount::Team,
            RuleAccount::TeamVested,
            &mut team,
        ),
    ] {
        if total == 0 {
            continue;
        }
        let target = mul_div(total, mined, cap);
        let already = s.rule_balance(vested);
        let delta = target.saturating_sub(already);
        if delta > 0 {
            let move_amt = delta.min(s.rule_balance(locked));
            if move_amt > 0 {
                s.rule_sub(locked, move_amt);
                s.rule_add(vested, move_amt);
                *out = move_amt;
            }
        }
    }
    if investors > 0 || team > 0 {
        effects.push(Effect::Vested {
            epoch,
            investors,
            team,
        });
    }
}
