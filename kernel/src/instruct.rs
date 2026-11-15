//! Standing instructions (GDD 9.12): a few numbers an account sets once, which the kernel reads at
//! three moments: a mining share is credited, a heat pays, Embers are paid. Each acts once for each
//! payment and can move no more than arrived.

use crate::effect::{Effect, Refusal};
use crate::market;
use crate::num::{part, Amount};
use crate::staking;
use crate::state::{EmberRule, Instructions, Order, OrderOwner, State};
use crate::types::{AccountId, Asset};

/// Sets an account's standing instructions. Only the account's own key can: a session key or a
/// mandate has no way to send this for its owner.
pub(crate) fn set(s: &mut State, who: AccountId, i: Instructions) -> Result<(), Refusal> {
    // Accounts that earn no Embers have nothing to set.
    if s.is_barred(&who) {
        return Err(Refusal::NotAllowed);
    }
    let mining = i.mining_stake_bps as u32 + i.mining_swap_bps as u32;
    let wins = i.win_stake_bps as u32 + i.win_swap_bps as u32 + i.win_send_bps as u32;
    if mining > 10_000
        || wins > 10_000
        || i.stake_months > s.params.max_months
        || i.win_send_to == Some(who)
    {
        return Err(Refusal::BadInstructions);
    }
    if i.win_send_bps > 0 && i.win_send_to.is_none() {
        return Err(Refusal::BadInstructions);
    }
    s.account(who).instructions = i;
    Ok(())
}

/// Carries out an account's instruction on MINE that was just credited to it: a mining share
/// (`mining`) or winnings. The parts are taken from what arrived and from nothing else.
pub(crate) fn mine_arrived(
    s: &mut State,
    who: AccountId,
    arrived: Amount,
    mining: bool,
    effects: &mut Vec<Effect>,
) {
    let Some(account) = s.accounts.get(&who) else {
        return;
    };
    let i = account.instructions;
    // A mining share is ordinary MINE (decision 150): an instruction stakes or swaps it as it
    // would winnings. The send is for winnings only, as the instruction is written.
    let (stake_bps, swap_bps, send_bps) = if mining {
        (i.mining_stake_bps, i.mining_swap_bps, 0)
    } else {
        (i.win_stake_bps, i.win_swap_bps, i.win_send_bps)
    };
    if arrived == 0 || (stake_bps == 0 && swap_bps == 0 && send_bps == 0) {
        return;
    }
    let mut staked = part(arrived, stake_bps as u32);
    let mut swapped = part(arrived, swap_bps as u32);
    let mut sent = part(arrived, send_bps as u32);
    if staked > 0 && staking::stake_by_rule(s, who, staked).is_err() {
        staked = 0;
    }
    if swapped > 0 {
        if !s.ember_ended() && s.debit(who, swapped).is_ok() {
            s.batch.push(Order {
                owner: OrderOwner::Account(who),
                sell: Asset::Mine,
                amount: swapped,
                min_out: 0,
                then_stake: false,
            });
        } else {
            swapped = 0;
        }
    }
    if sent > 0 {
        match i.win_send_to {
            Some(to)
                if s.accounts.contains_key(&to)
                    && !s.is_service_key(&to)
                    && s.debit(who, sent).is_ok() =>
            {
                s.credit(to, sent)
            }
            _ => sent = 0,
        }
    }
    effects.push(Effect::Instructed {
        account: who,
        arrived,
        staked,
        swapped,
        sent,
        kept: arrived - staked - swapped - sent,
    });
}

/// Carries out an account's instruction on Embers that were just paid to it.
pub(crate) fn embers_arrived(
    s: &mut State,
    who: AccountId,
    arrived: Amount,
    effects: &mut Vec<Effect>,
) {
    let Some(account) = s.accounts.get(&who) else {
        return;
    };
    let i = account.instructions;
    if arrived == 0 || s.ember_ended() {
        return;
    }
    let (mut swapped, mut waiting) = (0, 0);
    match i.embers {
        EmberRule::Hold => return,
        EmberRule::Swap => {
            if s.debit_embers(who, arrived).is_ok() {
                s.batch.push(Order {
                    owner: OrderOwner::Account(who),
                    sell: Asset::Ember,
                    amount: arrived,
                    min_out: 0,
                    then_stake: i.embers_then_stake,
                });
                swapped = arrived;
            }
        }
        EmberRule::SwapAt => {
            if market::add_waiting_embers(s, who, arrived, i.embers_level, i.embers_then_stake) {
                waiting = arrived;
            }
        }
    }
    effects.push(Effect::EmbersInstructed {
        account: who,
        arrived,
        swapped,
        waiting,
        kept: arrived - swapped - waiting,
    });
}
