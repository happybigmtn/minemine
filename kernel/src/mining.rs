//! The mint rule (GDD 9.1, 9.2, 9.9; invariants 2 and 15). The mining layer says who did which
//! minutes' work; the kernel credits equal shares on the schedule, and the treasury one for one.

use crate::effect::{Effect, Refusal};
use crate::input::MiningClose;
use crate::instruct;
use crate::num::{add, mul_div, part, sub, Amount};
use crate::state::State;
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

/// Credits one closed mining epoch.
///
/// Each minute's pool is a sixtieth of the epoch's, divided equally among the accounts that did
/// that minute's work. A minute nobody mined mints nothing, and neither does the remainder of a
/// division, so supply can only fall short. The treasury is credited exactly what miners were.
pub(crate) fn close(
    s: &mut State,
    c: &MiningClose,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let minutes = s.params.minutes;
    // Credited at the close of the following hour, once, and in order.
    let ready = c
        .epoch
        .checked_add(s.params.credit_after_epochs)
        .is_some_and(|e| e <= s.epoch);
    if c.epoch < s.mining.next_epoch || !ready {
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
    let mut miners = [0u64; 64];
    let (mut all_shares, mut fleet_shares) = (0u64, 0u64);
    for share in &c.shares {
        if !counts(s, &share.account) {
            continue;
        }
        let n = share.minutes.count_ones() as u64;
        all_shares += n;
        if s.params.keys.fleet.contains(&share.account) {
            fleet_shares += n;
        }
        for (m, count) in miners.iter_mut().enumerate().take(minutes as usize) {
            if share.minutes >> m & 1 == 1 {
                *count += 1;
            }
        }
    }
    let minute_pool = s.params.minute_pool(c.epoch);
    let mut each = [0 as Amount; 64];
    let mut total: Amount = 0;
    for m in 0..minutes as usize {
        if miners[m] > 0 {
            each[m] = minute_pool / miners[m] as Amount;
            total = add(total, each[m] * miners[m] as Amount);
            // What one account was credited for a minute, toward "a person's day" (GDD 9.3).
            s.ladder.share_sum = add(s.ladder.share_sum, each[m]);
            s.ladder.minutes += 1;
        }
    }
    s.mining.next_epoch = c.epoch + 1;
    // The mined total never passes its cap. The schedule's own sum is under it (`Params::check`),
    // so this never binds; it is here so that the bound does not rest on that sum.
    if total > sub(s.params.mined_cap, s.supply.mined) {
        total = 0;
    }
    if total == 0 {
        effects.push(Effect::Mined {
            epoch: c.epoch,
            miners: 0,
            treasury: 0,
            builders: 0,
            shares: 0,
        });
        return Ok(());
    }
    let (faucet_parts, bots_parts) = (
        s.params.fleet_faucet_parts as Amount,
        s.params.fleet_bots_parts as Amount,
    );
    for share in &c.shares {
        if !counts(s, &share.account) {
            continue;
        }
        let mut amount: Amount = 0;
        for (m, one) in each.iter().enumerate().take(minutes as usize) {
            if share.minutes >> m & 1 == 1 {
                amount = add(amount, *one);
            }
        }
        if s.params.keys.fleet.contains(&share.account) {
            // What the fleet mines is rule-bound: two parts to the faucet, one to the bots (GDD 9.2).
            let faucet = mul_div(amount, faucet_parts, faucet_parts + bots_parts);
            s.rule_add(RuleAccount::Faucet, faucet);
            s.rule_add(RuleAccount::Bots, amount - faucet);
        } else {
            s.credit(share.account, amount);
            instruct::mine_arrived(s, share.account, amount, true, effects);
        }
    }
    s.supply.mined = add(s.supply.mined, total);
    let builders = credit_treasury(s, total);
    if !s.mining.fleet_stopped && !s.params.keys.fleet.is_empty() {
        // Under 5% of an epoch's valid shares for 30 days running, and the fleet stops for good.
        if (fleet_shares as u128) * 10_000 < (all_shares as u128) * s.params.fleet_stop_bps as u128
        {
            s.mining.fleet_low_epochs += 1;
            if s.mining.fleet_low_epochs >= s.params.fleet_stop_epochs {
                s.mining.fleet_stopped = true;
                effects.push(Effect::FleetStopped);
            }
        } else {
            s.mining.fleet_low_epochs = 0;
        }
    }
    effects.push(Effect::Mined {
        epoch: c.epoch,
        miners: total,
        treasury: total,
        builders,
        shares: all_shares,
    });
    Ok(())
}

/// Credits the treasury one for one with what was mined: the fixed shares pass to the rule-bound
/// accounts and the rest stays with the builders, liquid at once (invariant 15). Returns the
/// builders' part.
fn credit_treasury(s: &mut State, amount: Amount) -> Amount {
    s.supply.treasury_credit = add(s.supply.treasury_credit, amount);
    let shares = s.params.treasury_shares.clone();
    let mut left = amount;
    for (account, bps) in [
        (RuleAccount::Places, shares.places),
        (RuleAccount::Bench, shares.bench),
        (RuleAccount::FundedSeats, shares.funded_seats),
        (RuleAccount::Evidence, shares.evidence),
        (RuleAccount::HeldBack, shares.held_back),
        (RuleAccount::Faucet, shares.faucet),
        (RuleAccount::Bots, shares.bots),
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
