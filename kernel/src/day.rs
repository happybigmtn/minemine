//! What happens by the day (GDD 9.5 "The rule", 9.6, 9.9; invariants 11 and 12): the day's
//! revenue to stakers by weight, the day's Embers for play, invitations and holding, the pay of
//! validators' places, the fading of rake credits, and stakes that are due back.

use crate::effect::Effect;
use crate::instruct;
use crate::num::{add, checked_mul_div, mul_div, part, sub, Amount};
use crate::staking;
use crate::state::{DayBudgets, State};
use crate::types::{AccountId, PlaceHolder, RuleAccount};
use std::collections::BTreeMap;

/// The most one account's ask for Embers is counted as, before asks are scaled to the budget.
const ASK_CAP: Amount = 1 << 96;

fn merge(into: &mut BTreeMap<AccountId, Amount>, from: BTreeMap<AccountId, Amount>) {
    if into.is_empty() {
        *into = from;
        return;
    }
    for (id, amount) in from {
        let entry = into.entry(id).or_insert(0);
        *entry = add(*entry, amount);
    }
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
    let play = core::mem::take(&mut r.play_today);
    merge(&mut r.play_closed, play);
    let invites = core::mem::take(&mut r.invite_today);
    merge(&mut r.invite_closed, invites);
    r.pending = true;
    r.pay_epoch = 0;
    // Rake credits lose half their value every 365 days: each day they keep a fixed part.
    let mut keep: Amount = 1_000_000_000;
    for _ in 0..passed.min(36_500) {
        keep = keep * s.params.credit_keep_ppb as Amount / 1_000_000_000;
    }
    for account in s.accounts.values_mut() {
        if account.credits > 0 {
            account.credits = mul_div(account.credits, keep, 1_000_000_000);
        }
    }
    staking::release_due(s);
    pay_places(s, effects);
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
    let play = core::mem::take(&mut s.revenue.play_closed);
    let invites = core::mem::take(&mut s.revenue.invite_closed);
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

    // MINE: the treasury's stake first, under its cap; the rest by weight among the others.
    let mut mine_treasury = 0;
    if weight_treasury > 0 {
        let by_weight = mul_div(
            mine_taken,
            weight_treasury,
            add(weight_treasury, weight_others),
        );
        mine_treasury = by_weight.min(part(mine_taken, s.params.treasury_cap_bps));
        s.credit(treasury, mine_treasury);
    }
    let for_others = mine_taken - mine_treasury;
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

    // Embers: one part in 365 of those not yet paid. First play, then invitations, scaled down
    // alike if together they ask for more; everything left to stakers by weight.
    let (mut embers_budget, mut embers_play, mut embers_invites, mut embers_stakers) = (0, 0, 0, 0);
    if !s.ending.done {
        embers_budget = s.incentives / s.params.incentive_days as Amount;
        // The pool's average price over the days paid: MINE-milliseconds over Ember-milliseconds.
        let (pe, pm) = if price_mine > 0 && price_embers > 0 {
            (price_embers, price_mine)
        } else {
            (s.pool.embers, s.pool.mine)
        };
        let worth = |rake: Amount, bps: u32| -> Amount {
            if pm == 0 {
                return 0;
            }
            // An ask may be far above the day's budget; the scaling below brings all asks down
            // alike. The cap only keeps their sum inside 128 bits, and is a million times more
            // Embers than exist.
            checked_mul_div(part(rake, bps), pe, pm)
                .unwrap_or(ASK_CAP)
                .min(ASK_CAP)
        };
        let mut asks: Vec<(AccountId, Amount, bool)> =
            Vec::with_capacity(play.len() + invites.len());
        let mut asked: Amount = 0;
        for (id, rake) in &play {
            let ask = worth(*rake, s.params.play_reward_bps);
            asked = add(asked, ask);
            asks.push((*id, ask, false));
        }
        for (id, rake) in &invites {
            let ask = worth(*rake, s.params.invite_reward_bps);
            asked = add(asked, ask);
            asks.push((*id, ask, true));
        }
        for (id, ask, invite) in asks {
            // Never to the treasury or another barred account (invariant 12).
            if s.is_barred(&id) {
                continue;
            }
            let amount = if asked > embers_budget {
                mul_div(ask, embers_budget, asked)
            } else {
                ask
            };
            if amount == 0 {
                continue;
            }
            s.credit_embers(id, amount);
            instruct::embers_arrived(s, id, amount, effects);
            if invite {
                embers_invites = add(embers_invites, amount);
            } else {
                embers_play = add(embers_play, amount);
            }
        }
        let left = sub(embers_budget, add(embers_play, embers_invites));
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
            add(add(embers_play, embers_invites), embers_stakers - from_fees),
        );
    }
    effects.push(Effect::DayPaid {
        mine_taken,
        mine_paid,
        mine_treasury,
        mine_carried,
        embers_budget,
        embers_play,
        embers_invites,
        embers_stakers,
    });
}
