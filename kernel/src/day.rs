//! What happens by the day (GDD 9.3, 9.5 "The rule", 9.6, 9.9; invariants 11, 12 and 16): the
//! day's revenue to stakers by weight, the day's Embers to kept newcomers, their inviters and
//! stakers, the pay of validators' places, the fading of rake credits, stakes that are due back,
//! and the ladder's move.

use crate::effect::Effect;
use crate::instruct;
use crate::num::{add, checked_mul_div, mul_div, part, sub, Amount};
use crate::payout;
use crate::staking;
use crate::state::{DayBudgets, State};
use crate::types::{AccountId, PlaceHolder, RuleAccount};

/// The most one account's ask for Embers is counted as, before asks are scaled to the budget.
const ASK_CAP: Amount = 1 << 96;

/// Updates a drop's 7-day EMA trailing daily ordinary fees across `passed` rolled chain days
/// (`6/7 * prev + 1/7 * today` on the closing day, decaying `6/7` per additional idle day, capped
/// at `64` steps for D-505 bounded block work; exact 256-bit math, zero overflow at `1e25+` wei).
pub(crate) fn roll_trailing_daily_fees(prev: Amount, today: Amount, passed: u64) -> Amount {
    if passed == 0 {
        return prev;
    }
    let mut trailing = if prev == 0 {
        today
    } else {
        let num = crate::num::add_wide(crate::num::mul_wide(prev, 6), (0, today));
        crate::num::div_rem_wide(num.0, num.1, 7).map_or(prev, |(q, _)| q)
    };
    let idle_days = passed.saturating_sub(1).min(64);
    for _ in 0..idle_days {
        if trailing == 0 {
            break;
        }
        let num = crate::num::mul_wide(trailing, 6);
        trailing = crate::num::div_rem_wide(num.0, num.1, 7).map_or(0, |(q, _)| q);
    }
    trailing
}

/// A new day began, `passed` days after the last one the chain saw.
pub(crate) fn roll(s: &mut State, passed: u64, effects: &mut Vec<Effect>) {
    s.budgets = DayBudgets::default();
    // The day that ended is closed and waits for its payment. If an earlier day was never paid
    // (staking not yet open, or nobody to pay), the two are paid together.
    let r = &mut s.revenue;
    r.mine_closed = add(r.mine_closed, core::mem::take(&mut r.mine_today));
    r.embers_closed = add(r.embers_closed, core::mem::take(&mut r.embers_today));
    r.price_mine_closed = r
        .price_mine_closed
        .saturating_add(core::mem::take(&mut r.price_mine_today));
    r.price_embers_closed = r
        .price_embers_closed
        .saturating_add(core::mem::take(&mut r.price_embers_today));
    for (id, amount) in r.played_today.drain_all() {
        let closed = r.played_closed.get(&id).copied().unwrap_or(0);
        r.played_closed.insert(id, add(closed, amount));
    }
    r.pending = true;
    r.pay_epoch = 0;
    // D-505: Rake credits decay lazily on read/write (`State::effective_credits` / `touch_credits`)
    // via `Account::credits_day` — zero O(N) scan of `State::accounts` on day roll.
    staking::release_due(s);
    crate::biz::prune_receipts(s);
    crate::biz::prune_day_roll(s);
    // V4 Guard D: roll 7-day EMA trailing daily ordinary fees for `02 EDGE` and active business pools.
    if s.house.fees_today > 0 || s.house.trailing_daily_fees > 0 {
        let today = core::mem::take(&mut s.house.fees_today);
        s.house.trailing_daily_fees =
            roll_trailing_daily_fees(s.house.trailing_daily_fees, today, passed);
    }
    let fee_pools: Vec<crate::types::BusinessId> = s
        .biz_pools
        .iter()
        .filter(|(_, p)| p.fees_today > 0 || p.trailing_daily_fees > 0)
        .map(|(&b, _)| b)
        .collect();
    for b in fee_pools {
        if let Some(p) = s.biz_pools.get_mut(&b) {
            let today = core::mem::take(&mut p.fees_today);
            p.trailing_daily_fees =
                roll_trailing_daily_fees(p.trailing_daily_fees, today, passed);
        }
    }
    prune_expired_loss_claim(s);
    pay_places(s, effects);
    // Accounts past their 120th day are no longer newcomers and leave the index.
    loop {
        let oldest = s.born.iter().next().copied();
        match oldest {
            Some(first) if first.0.saturating_add(s.params.invite_to_day) <= s.day => {
                s.born.remove(&first);
            }
            _ => break,
        }
    }
    move_ladder(s, effects);
    // Daily fleet retirement (GDD 9.2; D-303): evaluate the fleet's share of the day's valid
    // mining shares once per UTC day, decoupled from epoch length so shorter epochs do not
    // suppress retirement under diurnal swings.
    let shares = core::mem::take(&mut s.mining.shares_today);
    let fleet_shares = core::mem::take(&mut s.mining.fleet_shares_today);
    if !s.mining.fleet_stopped && !s.params.keys.fleet.is_empty() && shares > 0 {
        if (fleet_shares as u128) * 10_000 < (shares as u128) * s.params.fleet_stop_bps as u128 {
            s.mining.fleet_low_days += 1;
            if s.params.fleet_stop_days > 0 && s.mining.fleet_low_days >= s.params.fleet_stop_days {
                s.mining.fleet_stopped = true;
                effects.push(Effect::FleetStopped);
            }
        } else {
            s.mining.fleet_low_days = 0;
        }
    }
}

/// Bounded post-expiry pruning of D-497 loss-claim bitset nullifier pages (`<= 64` pages per call).
/// Once all nullifier pages are pruned, clears the expired config and deterministically sweeps any
/// remaining unclaimed `RuleAccount::LossClaim` balance into `RuleAccount::HeldBack` (preserving
/// exact 1B MINE conservation without inflating `supply.mined` or insider vesting).
pub(crate) fn prune_expired_loss_claim(s: &mut State) -> usize {
    let Some(cfg) = s.loss_claim else {
        return 0;
    };
    if s.height <= cfg.expires_height {
        return 0;
    }
    let pages: Vec<u16> = s.loss_claim_nullifiers.keys().take(64).copied().collect();
    let count = pages.len();
    for p in pages {
        s.loss_claim_nullifiers.remove(&p);
    }
    if s.loss_claim_nullifiers.is_empty() {
        s.loss_claim = None;
        let unclaimed = s.rule_balance(RuleAccount::LossClaim);
        if unclaimed > 0 {
            s.rule_sub(RuleAccount::LossClaim, unclaimed);
            s.rule_add(RuleAccount::HeldBack, unclaimed);
        }
        return count + 1;
    }
    count
}

/// The ladder of tiers moves by formula (GDD 9.3; 10.7, invariant 16). Every `ladder_days` the
/// chain computes a person's day: the mining share of one account that claimed `ladder_minutes`
/// minutes a day, averaged over the period. If that is under `ladder_floor_buy_ins` lowest
/// buy-ins, every buy-in is divided by ten. It never moves up, and grants move with it.
///
/// This lane's reading where the design is silent: the average is over the minutes that were
/// mined; a period with none moves nothing; the ladder stops where a buy-in would no longer be
/// divided exactly by the rake's three parts; and every buy-in waiting in a lobby goes back in
/// full, because it was held at the old price.
fn move_ladder(s: &mut State, effects: &mut Vec<Effect>) {
    if s.day < s.ladder.since_day.saturating_add(s.params.ladder_days) {
        return;
    }
    let (sum, minutes) = (s.ladder.share_sum, s.ladder.minutes);
    s.ladder.since_day = s.day;
    s.ladder.share_sum = 0;
    s.ladder.minutes = 0;
    let Some(lowest) = s.buy_in(0) else {
        return;
    };
    if minutes == 0 {
        return;
    }
    let p = &s.params;
    let person_day = mul_div(sum, p.ladder_minutes as Amount, minutes as Amount);
    if person_day >= lowest.saturating_mul(p.ladder_floor_buy_ins as Amount) {
        return;
    }
    let next = lowest / 10;
    let exact = |bps: u32| (next * bps as Amount).is_multiple_of(crate::num::BPS);
    if !lowest.is_multiple_of(10)
        || next == 0
        || !exact(p.rake_burn_bps)
        || !exact(p.rake_places_bps)
        || !exact(p.rake_stakers_bps)
        || s.ladder.moves == u8::MAX
    {
        return;
    }
    crate::tables::release_all(s);
    s.ladder.moves += 1;
    effects.push(Effect::LadderMoved {
        moves: s.ladder.moves,
        lowest: next,
    });
}

/// Divides the places' pot equally by target place: to the outside operator that holds a place, to
/// the project for one place however many it holds, and to the store for the rest (GDD 9.9).
fn pay_places(s: &mut State, effects: &mut Vec<Effect>) {
    let each = s.rule_balance(RuleAccount::Places) / s.params.target_places as Amount;
    if each == 0 {
        return;
    }
    let (mut outsiders, mut project, mut stored) = (0, 0, 0);
    let places = s.places.clone();
    for holder in places {
        match holder {
            PlaceHolder::Outsider(id) => {
                s.credit(id, each);
                outsiders = add(outsiders, each);
            }
            PlaceHolder::Project if project == 0 => {
                let treasury = s.params.keys.treasury;
                s.credit(treasury, each);
                project = each;
            }
            _ => stored = add(stored, each),
        }
    }
    s.rule_sub(RuleAccount::Places, add(add(outsiders, project), stored));
    s.rule_add(RuleAccount::PlacesStore, stored);
    effects.push(Effect::PlacesPaid {
        outsiders,
        project,
        stored,
    });
}

/// The epoch at which the closed day is paid: the hour the beacon drew, or the day's last hour if
/// no beacon came.
pub(crate) fn pay_epoch(s: &State) -> u64 {
    if s.revenue.pay_epoch > 0 {
        s.revenue.pay_epoch - 1
    } else {
        s.day * s.params.day_epochs + (s.params.day_epochs - 1)
    }
}

/// Pays the closed day: revenue in MINE and the day's Embers.
///
/// What is paid out for a day equals what was taken in for it; what rounding leaves, or what
/// nobody was there to receive, is carried to the next day and never lost. Stakes made from the
/// treasury receive at most their cap of the day's MINE and no Embers; what their weight would
/// give above the cap stays with the other stakers.
pub(crate) fn pay(s: &mut State, effects: &mut Vec<Effect>) {
    let treasury = s.params.keys.treasury;
    let mine_taken = core::mem::take(&mut s.revenue.mine_closed);
    let embers_taken = core::mem::take(&mut s.revenue.embers_closed);
    let price_mine = core::mem::take(&mut s.revenue.price_mine_closed);
    let price_embers = core::mem::take(&mut s.revenue.price_embers_closed);
    s.revenue.pending = false;
    s.revenue.pay_epoch = 0;

    // Weights, as they stand at the moment of payment.
    let mut weights: Vec<(AccountId, Amount)> = Vec::with_capacity(s.stakes.len());
    let (mut weight_others, mut weight_treasury, mut weight_embers) =
        (0 as Amount, 0 as Amount, 0 as Amount);
    for (id, stake) in &s.stakes {
        if stake.staked == 0 {
            continue;
        }
        let w = staking::weight(s, id, stake);
        if *id == treasury {
            weight_treasury = w;
        } else {
            weight_others = add(weight_others, w);
            if !s.is_barred(id) {
                weight_embers = add(weight_embers, w);
            }
            weights.push((*id, w));
        }
    }

    // The bot pool's band has first call on the day's staking revenue in MINE: all of it under
    // the floor, a falling part inside the band, none over the top (GDD 9.3, 9.6; decision 65).
    // Embers are not revenue for this rule.
    let band = payout::band(s);
    // What the pool holds above its top is paid to players, by the rule the parameters name, and
    // not to stakers by weight (decision 69). The excess is the pool's as it stood before today's
    // revenue: it is paid first, so that nothing taken from stakers is ever paid out.
    let players: Vec<(AccountId, Amount)> = s.revenue.played_closed.drain_all();
    if let Some((_, top)) = band {
        pay_excess(s, top, &players, effects);
    }
    let mine_pool = band.map_or(0, |(floor, top)| {
        payout::first_call(s.rule_balance(RuleAccount::Bots), floor, top, mine_taken)
    });
    s.rule_add(RuleAccount::Bots, mine_pool);
    let for_stakers = mine_taken - mine_pool;

    // MINE: the treasury's stake first, under its cap; the rest by weight among the others.
    let mut mine_treasury = 0;
    if weight_treasury > 0 {
        let by_weight = mul_div(
            for_stakers,
            weight_treasury,
            add(weight_treasury, weight_others),
        );
        mine_treasury = by_weight.min(part(for_stakers, s.params.treasury_cap_bps));
        s.credit(treasury, mine_treasury);
    }
    let for_others = for_stakers - mine_treasury;
    let mut mine_paid = 0;
    if weight_others > 0 {
        for (id, w) in &weights {
            let amount = mul_div(for_others, *w, weight_others);
            s.credit(*id, amount);
            mine_paid = add(mine_paid, amount);
        }
    }
    let mine_carried = for_others - mine_paid;
    s.revenue.mine_today = add(s.revenue.mine_today, mine_carried);

    // Embers: one part in 365 of those not yet paid (GDD 9.5, "The rule"). First kept newcomers,
    // each up to the cap, and whoever invited them a quarter as much again, scaled down alike if
    // together they ask for more than the budget; everything left to stakers by weight. Nothing
    // is paid in proportion to rake, to minutes mined or to volume traded.
    let (mut embers_budget, mut embers_newcomers, mut embers_invites, mut embers_stakers) =
        (0, 0, 0, 0);
    if s.params.forward.on() && !s.ending.done {
        pay_rewards(s, effects);
    }
    if !s.ember_ended() {
        embers_budget = s.incentives / s.params.incentive_days as Amount;
        // The pool's average price over the days paid: MINE-milliseconds over Ember-milliseconds.
        let (pe, pm) = if price_mine > 0 && price_embers > 0 {
            (price_embers, price_mine)
        } else {
            (s.pool.embers, s.pool.mine)
        };
        // What a kept newcomer may be paid: Embers worth the cap in lowest buy-ins at that price.
        // The ask's own cap only keeps the sum of asks inside 128 bits, and is a million times
        // more Embers than exist.
        let cap_mine = s
            .buy_in(0)
            .unwrap_or(0)
            .saturating_mul(s.params.newcomer_cap_buy_ins as Amount);
        let worth = |mine: Amount| -> Amount {
            if pm == 0 {
                0
            } else {
                checked_mul_div(mine, pe, pm)
                    .unwrap_or(ASK_CAP)
                    .min(ASK_CAP)
            }
        };
        let wants = newcomer_wants(s, cap_mine);
        let mut asks: Vec<(AccountId, Amount, bool)> = Vec::new();
        let mut asked: Amount = 0;
        for (inviter, id, want) in wants {
            let ask = worth(want);
            asked = add(asked, ask);
            asks.push((id, ask, false));
            // Its inviter is the account whose invite carried its first MINE, if there was one.
            // Never the treasury or another barred account (invariant 12).
            let Some(inviter) = inviter else {
                continue;
            };
            let born = s.accounts.get(&id).map_or(0, |a| a.born_day);
            let active = s
                .accounts
                .get(&inviter)
                .is_some_and(|a| a.active_day != 0 && a.active_day - 1 < born);
            if !s.is_barred(&inviter) && (active || !s.params.inviter_active_first) {
                let invite_ask = part(ask, s.params.invite_reward_bps);
                asked = add(asked, invite_ask);
                asks.push((inviter, invite_ask, true));
            }
        }
        for (id, ask, invite) in asks {
            let amount = if asked > embers_budget {
                mul_div(ask, embers_budget, asked)
            } else {
                ask
            };
            if amount == 0 {
                continue;
            }
            s.credit_embers(id, amount);
            if invite {
                embers_invites = add(embers_invites, amount);
            } else {
                embers_newcomers = add(embers_newcomers, amount);
                // What it has drawn, in MINE at this payment's price, against its rake.
                let drawn = checked_mul_div(amount, pm, pe.max(1)).unwrap_or(Amount::MAX);
                let account = s.account(id);
                account.newcomer_drawn = account.newcomer_drawn.saturating_add(drawn);
            }
            instruct::embers_arrived(s, id, amount, effects);
        }
        let left = sub(embers_budget, add(embers_newcomers, embers_invites));
        let pot = add(embers_taken, left);
        if weight_embers > 0 {
            for (id, w) in &weights {
                if s.is_barred(id) {
                    continue;
                }
                let amount = mul_div(pot, *w, weight_embers);
                if amount == 0 {
                    continue;
                }
                s.credit_embers(*id, amount);
                instruct::embers_arrived(s, *id, amount, effects);
                embers_stakers = add(embers_stakers, amount);
            }
        }
        // Fees are paid out first; what is not paid of them is carried, and what is not paid of
        // the budget was never taken from the Embers not yet paid.
        let from_fees = embers_stakers.min(embers_taken);
        s.revenue.embers_today = add(s.revenue.embers_today, embers_taken - from_fees);
        s.incentives = sub(
            s.incentives,
            add(
                add(embers_newcomers, embers_invites),
                embers_stakers - from_fees,
            ),
        );
    }
    effects.push(Effect::DayPaid {
        mine_taken,
        mine_paid,
        mine_treasury,
        mine_carried,
        mine_pool,
        embers_budget,
        embers_newcomers,
        embers_invites,
        embers_stakers,
    });
}

/// What each kept newcomer asks for today, in MINE, with whoever invited it: the cap in lowest
/// buy-ins, held over its life to a part of the rake it has itself paid, and the newcomers one
/// account invited held to a cap between them (the guards of `Params::newcomer_rake_cap_bps`
/// and the three after it).
fn newcomer_wants(s: &State, cap_mine: Amount) -> Vec<(Option<AccountId>, AccountId, Amount)> {
    // Each kept newcomer's ask, in MINE, with whoever invited it. The guards are proposed
    // (`Params::newcomer_rake_cap_bps` and the three after it).
    let mut wants: Vec<(Option<AccountId>, AccountId, Amount)> = Vec::new();
    for id in kept_newcomers(s) {
        let Some(account) = s.accounts.get(&id) else {
            continue;
        };
        let mut want = cap_mine;
        if s.params.newcomer_rake_cap_bps > 0 {
            // Over its life, no more than a part of the rake it has itself paid.
            want = want.min(
                part(account.rake_paid, s.params.newcomer_rake_cap_bps)
                    .saturating_sub(account.newcomer_drawn),
            );
        }
        wants.push((account.inviter, id, want));
    }
    // The newcomers one account invited ask for no more than a cap between them, each scaled
    // down alike.
    if s.params.inviter_cap_buy_ins > 0 {
        let cap = s
            .buy_in(0)
            .unwrap_or(0)
            .saturating_mul(s.params.inviter_cap_buy_ins as Amount);
        wants.sort_by_key(|(inviter, id, _)| (*inviter, *id));
        let mut from = 0;
        while from < wants.len() {
            let inviter = wants[from].0;
            let mut to = from;
            let mut sum: Amount = 0;
            while to < wants.len() && wants[to].0 == inviter {
                sum = add(sum, wants[to].2);
                to += 1;
            }
            if inviter.is_some() && sum > cap {
                for want in &mut wants[from..to] {
                    want.2 = mul_div(want.2, cap, sum);
                }
            }
            from = to;
        }
    }
    wants
}

/// Rewards in MINE (GDD 9.5, "Rewards in MINE"; decision 116): each day one part in
/// `incentive_days` of what is not yet paid, to kept newcomers and their inviters only. A
/// newcomer is paid up to the cap in lowest buy-ins a day and, over its life, at most
/// `newcomer_rake_cap_bps` of the rake it has itself paid; its inviter a quarter as much again,
/// so the two together never draw more than that rake. All are scaled down alike if they ask
/// for more than the budget. Nothing is paid by weight of stake, and what is not asked for
/// stays unpaid.
fn pay_rewards(s: &mut State, effects: &mut Vec<Effect>) {
    let budget = s.rewards / s.params.incentive_days as Amount;
    if budget == 0 {
        return;
    }
    let cap_mine = s
        .buy_in(0)
        .unwrap_or(0)
        .saturating_mul(s.params.newcomer_cap_buy_ins as Amount);
    let mut asks: Vec<(AccountId, Amount, bool)> = Vec::new();
    let mut asked: Amount = 0;
    for (inviter, id, want) in newcomer_wants(s, cap_mine) {
        asked = add(asked, want);
        asks.push((id, want, false));
        let Some(inviter) = inviter else {
            continue;
        };
        let born = s.accounts.get(&id).map_or(0, |a| a.born_day);
        let active = s
            .accounts
            .get(&inviter)
            .is_some_and(|a| a.active_day != 0 && a.active_day - 1 < born);
        if !s.is_barred(&inviter) && (active || !s.params.inviter_active_first) {
            let invite_ask = part(want, s.params.invite_reward_bps);
            asked = add(asked, invite_ask);
            asks.push((inviter, invite_ask, true));
        }
    }
    let (mut newcomers, mut invites) = (0, 0);
    for (id, ask, invite) in asks {
        let amount = if asked > budget {
            mul_div(ask, budget, asked)
        } else {
            ask
        };
        if amount == 0 {
            continue;
        }
        s.credit(id, amount);
        if invite {
            invites = add(invites, amount);
        } else {
            newcomers = add(newcomers, amount);
            let account = s.account(id);
            account.newcomer_drawn = account.newcomer_drawn.saturating_add(amount);
        }
    }
    s.rewards = sub(s.rewards, add(newcomers, invites));
    effects.push(Effect::RewardsPaid {
        budget,
        newcomers,
        invites,
    });
}

/// Pays what the bot pool holds above its band's top to players (GDD 9.3; decision 69). The rule
/// decides who and how much; this checks that it never pays more than the excess, and moves it.
fn pay_excess(
    s: &mut State,
    top: Amount,
    players: &[(AccountId, Amount)],
    effects: &mut Vec<Effect>,
) {
    let excess = s.rule_balance(RuleAccount::Bots).saturating_sub(top);
    if excess == 0 {
        return;
    }
    let rule = payout::rule(s.params.pool_payout);
    let shares = rule.divide(s, players, excess);
    let bound = rule.pays_bound();
    let (mut paid, mut accounts) = (0 as Amount, 0u32);
    for share in shares {
        // Whatever the rule returned: never more than the excess, and never to a project key.
        let amount = share.amount.min(excess - paid);
        if amount == 0 || s.is_project_key(&share.account) {
            continue;
        }
        let epoch = s.epoch;
        let account = s.account(share.account);
        if bound {
            account.bound = add(account.bound, amount);
        } else {
            account.receive(epoch, amount);
            account.repaid = add(account.repaid, amount);
        }
        paid = add(paid, amount);
        accounts += 1;
    }
    s.rule_sub(RuleAccount::Bots, paid);
    effects.push(Effect::PoolPaid {
        excess,
        paid,
        accounts,
        bound,
    });
}

/// The kept newcomers of today (GDD 9.5): accounts between their 30th and their 120th day that
/// paid rake at a batched tier in at least three of the last four weeks, in order of the day they
/// were made. Accounts that earn no Embers are not among them (invariant 12).
fn kept_newcomers(s: &State) -> Vec<AccountId> {
    let p = &s.params;
    let week = s.day / 7;
    let mut kept = Vec::new();
    for &(born, id) in s.born.iter() {
        let age = s.day.saturating_sub(born);
        if age < p.invite_from_day {
            // The index is in order of birth: everyone after this one is younger still.
            break;
        }
        if age >= p.invite_to_day || s.is_barred(&id) {
            continue;
        }
        let Some(account) = s.accounts.get(&id) else {
            continue;
        };
        let weeks = crate::rules::weeks_played(account.play_weeks, account.play_week, week);
        if weeks.count_ones() >= p.newcomer_weeks as u32 {
            kept.push(id);
        }
    }
    kept
}
