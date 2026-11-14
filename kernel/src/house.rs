//! House mode's money (GDD decisions 143 and 144; `docs/build/HOUSE-MODE.md`, sections 3 and 6).
//!
//! A house round is a table of two seats: the account that bets, and the house bank. Its pool is
//! the account's stake and the bank's cover, the most the round can return less the stake. The
//! house layer (`chain/house`) knows the games: it works out the cover when a bet lands and what
//! the round returns when its luck is known. The kernel knows no game. It holds the pool, refuses
//! a return over it, takes the fee, and pays only the account that bet.
//!
//! - **The fee.** 2% of a round's net winnings, `returned - stake` when above zero, rounded down.
//!   A push or a loss pays none. All of it goes to stakers, by the path the rake's staker share
//!   takes (`Revenue::mine_today`, GDD 9.6). None is burned and none goes to validators or the bank.
//! - **The bank.** Credited the day-one loan from the market's reserve at genesis, and the
//!   treasury's held-back 3%, which repays the loan first (`credit`). Nothing signs for it.
//! - **The limit.** A round's stake times its cover is at most (c times the free bank) squared,
//!   with c = 0.01%: for one bet that returns m, stake x sqrt(m - 1) <= c x free. Open covers
//!   together are at most 5% of the bank. The bank never reaches zero: the limits shrink with it.
//! - **Kinds of MINE.** A grant's bound MINE is never staked (at zero edge it would free grants
//!   into ordinary MINE). Checked mined MINE is staked first and comes back as mined MINE; then
//!   unchecked MINE, as far as the account may have it in play, which comes back held to its hour
//!   (GDD 9.1, decision 68); then ordinary MINE. Only a public tournament frees mined MINE
//!   (decision 74).

use crate::effect::{Effect, Refusal, Returned};
use crate::num::{add, cmp_products, mul_div, part, sub, Amount};
use crate::state::{HouseRound, State};
use crate::types::{AccountId, GameId, RuleAccount};
use core::cmp::Ordering;

/// Takes the day-one loan from the market's reserve: as much of `HouseParams::loan` as the reserve
/// holds at genesis.
pub(crate) fn genesis(s: &mut State) {
    let loan = s
        .params
        .house
        .loan
        .min(s.rule_balance(RuleAccount::MarketReserve));
    if loan == 0 {
        return;
    }
    s.rule_sub(RuleAccount::MarketReserve, loan);
    let bank = &mut s.house;
    bank.loaned = loan;
    bank.credited = loan;
    bank.free = loan;
}

/// The treasury's held-back share of a credit (GDD 9.9, 3%): it repays the day-one loan to the
/// market's reserve first, and the rest is the bank's.
pub(crate) fn credit(s: &mut State, amount: Amount) {
    let owed = s.house.loaned - s.house.repaid;
    let repay = owed.min(amount);
    if repay > 0 {
        s.house.repaid = add(s.house.repaid, repay);
        s.rule_add(RuleAccount::MarketReserve, repay);
    }
    let rest = amount - repay;
    s.house.free = add(s.house.free, rest);
    s.house.credited = add(s.house.credited, rest);
}

/// The fee on a round that returned `returned` for `stake`.
pub fn fee_of(stake: Amount, returned: Amount, fee_bps: u32) -> Amount {
    part(returned.saturating_sub(stake), fee_bps)
}

/// Whether the bank, with `free` MINE free and `covers` put up, may cover a round of `stake` and
/// `cover`: the cover is free, open covers stay inside their share of the bank, and
/// `stake x cover <= (c x free)^2`. The house layer asks the same before it lets a bet through.
pub fn may_cover(
    free: Amount,
    covers: Amount,
    stake: Amount,
    cover: Amount,
    limit_ppm: u32,
    covers_bps: u32,
) -> bool {
    if cover > free {
        return false;
    }
    let bank = add(free, covers);
    if add(covers, cover) > part(bank, covers_bps) {
        return false;
    }
    let c_free = mul_div(free, limit_ppm as Amount, 1_000_000);
    cmp_products(stake, cover, c_free, c_free) != Ordering::Greater
}

/// The largest stake a single bet returning `num / den` (at least one) may have against this bank:
/// what the screen shows as "the largest stake". Zero if the bank cannot cover even that.
pub fn largest_stake(
    free: Amount,
    covers: Amount,
    num: Amount,
    den: Amount,
    limit_ppm: u32,
    covers_bps: u32,
) -> Amount {
    if den == 0 || num <= den {
        return free;
    }
    // stake * cover with cover = stake * (num - den) / den. Search by halving: the answer is
    // monotone in the stake and fits in a few dozen steps.
    let cover_of = |stake: Amount| -> Option<Amount> {
        let down = crate::num::checked_mul_div(stake, num - den, den)?;
        let exact = cmp_products(down, den, stake, num - den) == Ordering::Equal;
        Some(if exact { down } else { down + 1 })
    };
    let fits = |stake: Amount| {
        cover_of(stake)
            .is_some_and(|cover| may_cover(free, covers, stake, cover, limit_ppm, covers_bps))
    };
    let (mut lo, mut hi) = (0, add(free, covers));
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// A house bet lands: the stake is taken from the account and the cover from the bank.
pub(crate) fn bet(
    s: &mut State,
    who: AccountId,
    round: u64,
    game: GameId,
    stake: Amount,
    cover: Amount,
) -> Result<(), Refusal> {
    if s.opened.tables_day == 0 {
        return Err(Refusal::TablesShut);
    }
    if s.suspended.contains(&game) {
        return Err(Refusal::GameSuspended);
    }
    if round < s.house.next_round || round == u64::MAX || s.house_rounds.contains_key(&round) {
        return Err(Refusal::HouseRound);
    }
    // The project's keys play no round, and a delegated key may only buy in (invariant 9).
    if s.is_project_key(&who) || s.sessions.contains_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let p = s.params.house;
    if stake < p.min_stake {
        return Err(Refusal::HouseStake);
    }
    if !may_cover(
        s.house.free,
        s.house.covers,
        stake,
        cover,
        p.limit_ppm,
        p.covers_bps,
    ) {
        return Err(Refusal::HouseLimit);
    }
    let account = s.accounts.get(&who).ok_or(Refusal::NoAccount)?;
    // Mined MINE first, then unchecked MINE as far as the account may have it in play, then
    // ordinary MINE. Never a grant's bound MINE.
    let mined = account.mined.min(stake);
    let fresh = account
        .fresh
        .min(stake - mined)
        .min(account.checked.saturating_sub(account.in_play));
    let ordinary = stake - mined - fresh;
    if account.mine < ordinary {
        return Err(Refusal::Insufficient);
    }
    let account = s.account(who);
    account.mined -= mined;
    account.fresh -= fresh;
    account.in_play = add(account.in_play, fresh);
    account.mine -= ordinary;
    s.house.free -= cover;
    s.house.covers = add(s.house.covers, cover);
    s.house.next_round = round + 1;
    let opened_ms = s.time_ms;
    s.house_rounds.insert(
        round,
        HouseRound {
            account: who,
            game,
            stake,
            cover,
            mined,
            fresh,
            opened_ms,
        },
    );
    Ok(())
}

/// Pays an account `amount` of a round whose stake was `stake`, with `mined` and `fresh` of it
/// mined MINE: each kind's share of what comes back, rounded up for mined and unchecked MINE so
/// that ordinary MINE is never made of them, comes back as that kind.
fn pay(s: &mut State, who: AccountId, amount: Amount, round: &HouseRound) {
    let stake = round.stake.max(1);
    let mined = up(amount, round.mined, stake).min(amount);
    let fresh = up(amount, round.fresh, stake).min(amount - mined);
    let ordinary = amount - mined - fresh;
    let epoch = s.epoch;
    let open = s.accounts.get(&who).is_some_and(|a| a.open_shares > 0);
    if open {
        // Unchecked MINE comes back unchecked, as much as was staked of it; what it won beyond
        // that is held with this hour's shares until the hour is final, after any debt
        // (as a table pays, `tables::pay`).
        let back = fresh.min(round.fresh);
        let won = fresh - back;
        let account = s.account(who);
        account.fresh = add(account.fresh, back);
        account.in_play -= account.in_play.min(back);
        let paid = won.min(account.debt);
        account.debt -= paid;
        s.supply.owed = sub(s.supply.owed, paid);
        let held = won - paid;
        if held > 0 {
            let mut share = s.shares.get(&(epoch, who)).copied().unwrap_or_default();
            share.held = add(share.held, held);
            s.shares.insert((epoch, who), share);
        }
        s.credit_mined(who, mined);
    } else {
        // Every hour of the account is final: what was unchecked is checked now.
        let account = s.account(who);
        account.in_play -= account.in_play.min(round.fresh);
        s.credit_mined(who, add(mined, fresh));
    }
    s.credit(who, ordinary);
    s.collect_debt(who);
}

/// `amount * part / whole`, rounded up.
fn up(amount: Amount, part_: Amount, whole: Amount) -> Amount {
    if part_ == 0 {
        return 0;
    }
    let down = mul_div(amount, part_, whole);
    let exact = crate::num::cmp_products(down, whole, amount, part_) == Ordering::Equal;
    if exact {
        down
    } else {
        down + 1
    }
}

/// The house layer decides a round: it returns `returned` before the fee.
pub(crate) fn settle(
    s: &mut State,
    id: u64,
    returned: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = *s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    if returned > add(round.stake, round.cover) {
        return Err(Refusal::HouseStake);
    }
    s.house_rounds.remove(&id);
    let fee = fee_of(round.stake, returned, s.params.house.fee_bps);
    let bank = &mut s.house;
    bank.covers -= round.cover;
    bank.free = add(bank.free, add(round.stake, round.cover) - returned);
    if returned >= round.stake {
        bank.lost = add(bank.lost, returned - round.stake);
    } else {
        bank.won = add(bank.won, round.stake - returned);
    }
    bank.fees = add(bank.fees, fee);
    s.revenue.mine_today = add(s.revenue.mine_today, fee);
    pay(s, round.account, returned - fee, &round);
    fx.push(Effect::HouseSettled {
        round: id,
        account: round.account,
        game: round.game,
        stake: round.stake,
        cover: round.cover,
        returned,
        fee,
    });
    Ok(())
}

/// Returns a round whole: the stake to the account, each part as the kind it was, and the cover
/// to the bank.
pub(crate) fn give_back(
    s: &mut State,
    id: u64,
    why: Returned,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = s.house_rounds.remove(&id).ok_or(Refusal::HouseRound)?;
    s.house.covers -= round.cover;
    s.house.free = add(s.house.free, round.cover);
    let who = round.account;
    let epoch = s.epoch;
    let account = s.account(who);
    account.receive(epoch, round.stake - round.mined - round.fresh);
    account.in_play -= account.in_play.min(round.fresh);
    if account.open_shares > 0 {
        account.fresh = add(account.fresh, round.fresh);
        s.credit_mined(who, round.mined);
    } else {
        s.credit_mined(who, add(round.mined, round.fresh));
    }
    s.collect_debt(who);
    fx.push(Effect::HouseReturned {
        round: id,
        account: who,
        stake: round.stake,
        why,
    });
    Ok(())
}

/// Returns every open round across a gap, and any round open past its limit.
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
