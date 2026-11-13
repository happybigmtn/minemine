//! The Ember's pool, a block's batch, waiting swaps, the bank and the last batch (GDD 9.5, 9.8;
//! invariants 12 and 13).
//!
//! The pool holds `x` Embers and `y` MINE and keeps `x * y` from falling. All of a block's swaps
//! clear together. With `M` MINE and `E` Embers sold into the batch after fees, sales in the two
//! directions meet each other first and the difference trades against the pool, which leaves one
//! price for everyone: one Ember is worth `(y + M) / (x + E)` MINE. A seller of `m` MINE receives
//! `m * (x + E) / (y + M)` Embers and a seller of `e` Embers receives `e * (y + M) / (x + E)` MINE,
//! each rounded down, so the pool keeps the dust and its product can only rise.

use crate::effect::{Effect, Refusal};
use crate::input::Beacon;
use crate::num::{add, checked_mul_div, mul_div, part, sub, Amount};
use crate::params::{EMBER, PRICE_ONE};
use crate::rules::{bank_size, quote};
use crate::staking;
use crate::state::{Order, OrderOwner, State, Waiting};
use crate::types::{AccountId, Asset, RuleAccount};

/// Puts an account's swap into this block's batch. Its funds are held until the batch clears.
pub(crate) fn swap(
    s: &mut State,
    who: AccountId,
    sell: Asset,
    amount: Amount,
    min_out: Amount,
) -> Result<(), Refusal> {
    if s.ember_ended() {
        return Err(Refusal::EmberEnded);
    }
    if s.is_barred(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    match sell {
        Asset::Mine => s.debit(who, amount)?,
        Asset::Ember => s.debit_embers(who, amount)?,
    }
    s.batch.push(Order {
        owner: OrderOwner::Account(who),
        sell,
        amount,
        min_out,
        then_stake: false,
    });
    Ok(())
}

/// The price a waiting swap names, in MINE for one Ember: the least a seller of Embers will take,
/// or the most a seller of MINE will pay.
fn price_key(sell: Asset, amount: Amount, min_out: Amount) -> Amount {
    match sell {
        Asset::Ember => checked_mul_div(min_out, PRICE_ONE, amount).unwrap_or(Amount::MAX),
        Asset::Mine => checked_mul_div(amount, PRICE_ONE, min_out).unwrap_or(Amount::MAX),
    }
}

fn index_insert(s: &mut State, who: AccountId, w: &Waiting) {
    match w.sell {
        Asset::Ember => s.waiting_sell_embers.insert((w.price_key, who)),
        Asset::Mine => s.waiting_sell_mine.insert((w.price_key, who)),
    };
}

fn index_remove(s: &mut State, who: AccountId, w: &Waiting) {
    match w.sell {
        Asset::Ember => s.waiting_sell_embers.remove(&(w.price_key, who)),
        Asset::Mine => s.waiting_sell_mine.remove(&(w.price_key, who)),
    };
}

/// Leaves one swap to wait for a price. An account may have one, and its funds are held (GDD 9.12).
pub(crate) fn set_waiting(
    s: &mut State,
    who: AccountId,
    sell: Asset,
    amount: Amount,
    min_out: Amount,
    then_stake: bool,
) -> Result<(), Refusal> {
    if s.ember_ended() {
        return Err(Refusal::EmberEnded);
    }
    if s.is_barred(&who) {
        return Err(Refusal::NotAllowed);
    }
    if s.waiting.contains_key(&who) {
        return Err(Refusal::WaitingState);
    }
    if amount == 0 || min_out == 0 {
        return Err(Refusal::ZeroAmount);
    }
    match sell {
        Asset::Mine => s.debit(who, amount)?,
        Asset::Ember => s.debit_embers(who, amount)?,
    }
    let w = Waiting {
        sell,
        amount,
        min_out,
        then_stake,
        price_key: price_key(sell, amount, min_out),
    };
    index_insert(s, who, &w);
    s.waiting.insert(who, w);
    Ok(())
}

/// Cancels an account's waiting swap and returns its funds.
pub(crate) fn cancel_waiting(s: &mut State, who: AccountId) -> Result<(), Refusal> {
    let w = s.waiting.remove(&who).ok_or(Refusal::WaitingState)?;
    index_remove(s, who, &w);
    match w.sell {
        Asset::Mine => s.credit(who, w.amount),
        Asset::Ember => s.credit_embers(who, w.amount),
    }
    Ok(())
}

/// Adds Embers that just arrived to the account's waiting sale at `level` MINE for one Ember.
/// Returns whether they were taken; if the account's one waiting swap sells MINE, they stay put.
pub(crate) fn add_waiting_embers(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    level: Amount,
    then_stake: bool,
) -> bool {
    let was = s.waiting.get(&who).copied();
    if was.is_some_and(|w| w.sell != Asset::Mine) || was.is_none() {
        let total = add(was.map_or(0, |w| w.amount), amount);
        let Some(min_out) = checked_mul_div(total, level, EMBER) else {
            return false;
        };
        if s.debit_embers(who, amount).is_err() {
            return false;
        }
        if let Some(w) = was {
            index_remove(s, who, &w);
        }
        let min_out = min_out.max(1);
        let w = Waiting {
            sell: Asset::Ember,
            amount: total,
            min_out,
            then_stake,
            price_key: price_key(Asset::Ember, total, min_out),
        };
        index_insert(s, who, &w);
        s.waiting.insert(who, w);
        return true;
    }
    false
}

/// The hour's beacon lands: it draws the hour of the day's payment, and the bank's one trade
/// (GDD 9.5, "The rule, in eight lines"). Each draw reads its own bytes of the beacon.
pub(crate) fn beacon(
    s: &mut State,
    b: &Beacon,
    seed: &[u8; 32],
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    // Once an hour and never more: a beacon is used once, and none from the future.
    if b.epoch > s.epoch || b.epoch < s.bank.traded_epoch {
        return Err(Refusal::BadBeacon);
    }
    s.bank.traded_epoch = b.epoch + 1;
    // A day's payment lands at an hour nobody knew (bytes 17 and 18).
    if s.revenue.pending && s.revenue.pay_epoch == 0 {
        let hour = u16::from_be_bytes([b.value[17], b.value[18]]) as u64 % s.params.day_epochs;
        s.revenue.pay_epoch = s.day * s.params.day_epochs + hour + 1;
    }
    // With the forward the bank trades its shares (GDD 9.5, "The bank"): under the real rule
    // here, on the hour's beacon; in a staged launch from the block's seed (`forward::clock`).
    if s.params.forward.on() {
        if s.params.forward.bank_ms == 0 {
            // The draw is the beacon mixed with the seed of this block. The beacon's value is
            // public from the moment its delay is computed, before the block that lands it;
            // the block's seed is known only once the block before is certified, and the trade
            // is carried out here, before any of this block's transactions. So nobody can take
            // a position knowing which way the bank will trade
            // (`docs/build/FORWARD-BUILD.md`, section 6).
            let mut value = b.value;
            for (byte, mix) in value.iter_mut().zip(seed) {
                *byte ^= mix;
            }
            crate::forward::bank_trade(s, &value, effects);
        }
        return Ok(());
    }
    if s.ending.done || s.pool.embers == 0 || s.pool.mine == 0 {
        return Ok(());
    }
    // The mood persists with seven chances in eight (byte 0).
    if b.value[0].is_multiple_of(s.params.bank_flip_one_in) {
        s.bank.busy = !s.bank.busy;
    }
    // Lines 4 and 5: a share of the pool's Embers, and never more than a share of what the bank
    // itself holds, counted in Embers at the pool's price. So its trades shrink as its holdings do.
    let own_worth = s.bank.embers.saturating_add(
        checked_mul_div(s.bank.mine, s.pool.embers, s.pool.mine).unwrap_or(Amount::MAX),
    );
    let (pool_bps, own_bps) = if s.bank.busy {
        (s.params.bank_busy_bps, s.params.bank_own_busy_bps)
    } else {
        (s.params.bank_calm_bps, s.params.bank_own_calm_bps)
    };
    let size = bank_size(s.pool.embers, own_worth, pool_bps, own_bps);
    // It sells Embers for MINE with a chance equal to the share of its holdings that is Embers, at
    // the pool's price (bytes 1 to 16).
    let embers_worth =
        checked_mul_div(s.bank.embers, s.pool.mine, s.pool.embers).unwrap_or(Amount::MAX);
    let all = embers_worth.saturating_add(s.bank.mine);
    if all == 0 {
        return Ok(());
    }
    let mut draw = [0u8; 16];
    draw.copy_from_slice(&b.value[1..17]);
    let (sell, amount) = if u128::from_be_bytes(draw) % all < embers_worth {
        (Asset::Ember, size.min(s.bank.embers))
    } else {
        (
            Asset::Mine,
            checked_mul_div(size, s.pool.mine, s.pool.embers)
                .unwrap_or(Amount::MAX)
                .min(s.bank.mine),
        )
    };
    if amount == 0 {
        return Ok(());
    }
    // It never trades more than it holds, and it issues nothing: the order is its own funds.
    match sell {
        Asset::Ember => s.bank.embers -= amount,
        Asset::Mine => s.bank.mine -= amount,
    }
    s.batch.push(Order {
        owner: OrderOwner::Bank,
        sell,
        amount,
        min_out: 0,
        then_stake: false,
    });
    effects.push(Effect::BankTraded {
        sell,
        amount,
        busy: s.bank.busy,
    });
    Ok(())
}

/// Clears the block's batch at one price.
pub(crate) fn clear(s: &mut State, effects: &mut Vec<Effect>) {
    if !s.ending.done && s.pool.embers > 0 {
        // Waiting swaps whose price the pool has reached join the batch: the keenest first.
        let spot = checked_mul_div(s.pool.mine, PRICE_ONE, s.pool.embers).unwrap_or(Amount::MAX);
        let most = s.params.waiting_per_block as usize;
        let sellers = s
            .waiting_sell_embers
            .first_up_to(&(spot, AccountId([0xff; 32])), most);
        let buyers = s
            .waiting_sell_mine
            .last_from(&(spot, AccountId([0; 32])), most);
        for (_, id) in sellers.into_iter().chain(buyers) {
            if let Some(w) = s.waiting.get(&id) {
                s.batch.push(Order {
                    owner: OrderOwner::Waiting(id),
                    sell: w.sell,
                    amount: w.amount,
                    min_out: w.min_out,
                    then_stake: w.then_stake,
                });
            }
        }
    }
    if s.batch.is_empty() {
        return;
    }
    let orders = core::mem::take(&mut s.batch);
    let fee_bps = s.params.swap_fee_bps;
    let nets: Vec<Amount> = orders
        .iter()
        .map(|o| o.amount - part(o.amount, fee_bps))
        .collect();
    let mut live = vec![true; orders.len()];
    // A swap whose least is not met is not carried out. Taking it out moves the price, so the
    // price is found again until every swap left is met. Swaps only leave, so this ends.
    let (mut x1, mut y1, mut mine_in, mut embers_in);
    loop {
        (mine_in, embers_in) = (0, 0);
        for (i, o) in orders.iter().enumerate() {
            if live[i] {
                match o.sell {
                    Asset::Mine => mine_in = add(mine_in, nets[i]),
                    Asset::Ember => embers_in = add(embers_in, nets[i]),
                }
            }
        }
        x1 = add(s.pool.embers, embers_in);
        y1 = add(s.pool.mine, mine_in);
        let mut dropped = false;
        for (i, o) in orders.iter().enumerate() {
            if live[i] {
                let out = quote(o.sell, nets[i], x1, y1);
                if out == 0 || out < o.min_out {
                    live[i] = false;
                    dropped = true;
                }
            }
        }
        if !dropped {
            break;
        }
    }
    let (mut mine_out, mut embers_out, mut fee_mine, mut fee_embers) = (0, 0, 0, 0);
    let (mut cleared, mut unmet, mut still_waiting) = (0u32, 0u32, 0u32);
    for (i, o) in orders.iter().enumerate() {
        if !live[i] {
            unmet += 1;
            if matches!(o.owner, OrderOwner::Waiting(_)) {
                still_waiting += 1;
            }
            // Nothing moves: the funds go back whole. A waiting swap's funds never left.
            match (o.owner, o.sell) {
                (OrderOwner::Account(id), Asset::Mine) => s.credit(id, o.amount),
                (OrderOwner::Account(id), Asset::Ember) => s.credit_embers(id, o.amount),
                (OrderOwner::Bank, Asset::Mine) => s.bank.mine = add(s.bank.mine, o.amount),
                (OrderOwner::Bank, Asset::Ember) => s.bank.embers = add(s.bank.embers, o.amount),
                (OrderOwner::Waiting(_), _) => {}
            }
            continue;
        }
        cleared += 1;
        let out = quote(o.sell, nets[i], x1, y1);
        let fee = o.amount - nets[i];
        match o.sell {
            Asset::Mine => {
                fee_mine = add(fee_mine, fee);
                embers_out = add(embers_out, out);
            }
            Asset::Ember => {
                fee_embers = add(fee_embers, fee);
                mine_out = add(mine_out, out);
            }
        }
        let receiver = match o.owner {
            OrderOwner::Bank => None,
            OrderOwner::Account(id) => Some(id),
            OrderOwner::Waiting(id) => {
                if let Some(w) = s.waiting.remove(&id) {
                    index_remove(s, id, &w);
                }
                Some(id)
            }
        };
        match (receiver, o.sell) {
            (None, Asset::Mine) => s.bank.embers = add(s.bank.embers, out),
            (None, Asset::Ember) => s.bank.mine = add(s.bank.mine, out),
            (Some(id), Asset::Mine) => s.credit_embers(id, out),
            (Some(id), Asset::Ember) => {
                s.credit(id, out);
                if o.then_stake {
                    // If it cannot be staked (staking shut, or no term where one is needed), it is kept.
                    let _ = staking::stake_by_rule(s, id, out);
                }
            }
        }
    }
    // The pool never pays out more than it holds: each side's payouts are at most what the
    // batch left on that side, because every quote is a rounded-down share of it.
    s.pool.embers = sub(x1, embers_out);
    s.pool.mine = sub(y1, mine_out);
    // Fees go only to the stakers' account for the day, in the asset sold.
    s.revenue.mine_today = add(s.revenue.mine_today, fee_mine);
    s.revenue.embers_today = add(s.revenue.embers_today, fee_embers);
    // A block in which nothing happened but waiting swaps going on waiting reports nothing.
    if cleared == 0 && unmet == still_waiting {
        return;
    }
    effects.push(Effect::BatchCleared {
        mine_in,
        embers_in,
        mine_out,
        embers_out,
        fee_mine,
        fee_embers,
        cleared,
        unmet,
    });
}

/// The last batch (GDD 9.5): every Ember still held is sold through the pool at one price, with
/// the pool's own price impact. Holders of `H` Embers together receive `y * H / (x + H)` MINE,
/// which is always less than the pool holds. Then the pool's Embers, the bank's, the unpaid
/// incentives and the fees not yet paid are destroyed, and no Ember exists. What is left of the
/// pool's MINE, and the bank's, becomes the protocol's liquidity.
pub(crate) fn last_batch(s: &mut State, effects: &mut Vec<Effect>) {
    // Embers held for waiting swaps are still held by their accounts.
    let waiting: Vec<AccountId> = s.waiting.keys().copied().collect();
    for id in waiting {
        let _ = cancel_waiting(s, id);
    }
    let mut held: Amount = 0;
    for account in s.accounts.values() {
        held = add(held, account.embers);
    }
    let denominator = add(s.pool.embers, held);
    let mut paid: Amount = 0;
    if held > 0 {
        let pool_mine = s.pool.mine;
        let epoch = s.epoch;
        s.accounts.for_each_mut(|_, account| {
            if account.embers > 0 {
                let out = mul_div(account.embers, pool_mine, denominator);
                account.receive(epoch, out);
                account.embers = 0;
                paid = add(paid, out);
            }
        });
    }
    let liquidity = add(sub(s.pool.mine, paid), s.bank.mine);
    let destroyed = add(
        add(add(held, s.pool.embers), add(s.bank.embers, s.incentives)),
        add(s.revenue.embers_today, s.revenue.embers_closed),
    );
    s.pool.mine = 0;
    s.pool.embers = 0;
    s.bank.mine = 0;
    s.bank.embers = 0;
    s.incentives = 0;
    s.revenue.embers_today = 0;
    s.revenue.embers_closed = 0;
    s.rule_add(RuleAccount::Liquidity, liquidity);
    s.supply.embers_destroyed = add(s.supply.embers_destroyed, destroyed);
    s.ending.done = true;
    s.ending.crossing_day = s.day;
    staking::crossing(s);
    effects.push(Effect::LastBatch {
        embers_sold: held,
        mine_paid: paid,
        embers_destroyed: destroyed,
        liquidity,
    });
}
