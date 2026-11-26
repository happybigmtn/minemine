//! The forward on MINE's launch price (GDD 9.5, version 0.9.1; decisions 91 to 116;
//! `docs/build/FORWARD-BUILD.md`).
//!
//! A non-deliverable forward, collateralised and settled only in MINE. For each unit of notional
//! the kernel holds a **set** of `SCALE / floor` MINE in the pot and issues one Buy share and one
//! Sell share against it. At expiry a Sell share is paid `SCALE / S` MINE and the Buy share the
//! rest of its set, where `S` is the plain mean of the contract's last 30 daily prices. Every
//! share is backed in full, so no position can lose more than was posted for it and none is ever
//! liquidated.
//!
//! The maker is the only venue: a pool of Buy and Sell shares whose product never falls. The
//! price it shows is `floor * (buy + sell) / buy`. A day's price is the volume-weighted average
//! of the day's trades with the pool, and reads nothing from outside the chain.
//!
//! **Units.** A price is in 10^-12 USDC for one MINE. A unit of notional is 10^-9 USDC. MINE is in
//! its smallest unit, 10^-18. So a set is `10^21 / floor` units of MINE for one unit of notional:
//! at the opening floor of 0.0005 USDC, 2 * 10^12 units, which is 2,000 MINE for one USDC.
//! (GDD 9.5 writes the rule with a unit of notional of 10^-6 USDC; the finer unit is this
//! build's, so that what rounding does to a day's price is a thousand times smaller.)
//!
//! **Rounding.** Every division rounds against the trader and for the pool or the pot, by less
//! than one unit of what is divided: shares bought from the pool round down, sets taken back by
//! a close round down, a payout at expiry rounds down. What rounding leaves in the pot goes to
//! the maker when a settled contract's last position is paid. The fee rounds down, is charged on
//! what is taken, and is the maker's.
//!
//! The first half of this file is arithmetic over plain numbers, public so that a client can
//! quote with the kernel's own rule and so that each can be proven on its own. The second half
//! is the bookkeeping.

use crate::effect::{Effect, Refusal};
use crate::num::{add, checked_mul_div, cmp_products, part, Amount};
use crate::state::{Forward, Position, Settled, State};
use crate::types::{AccountId, RuleAccount, Side};
use crate::vault::{Vault, VaultSnapshot, VaultStatus};
use core::cmp::Ordering;

/// What one unit of notional's set holds, times the floor: 10^21.
pub const SCALE: Amount = 1_000_000_000_000_000_000_000;

/// The highest floor a contract may have: 1,000 USDC a MINE. A set is then a million units of
/// MINE, so what a set loses to rounding is under a millionth of it.
pub const FLOOR_MOST: Amount = 1_000_000_000_000_000;

/// The highest price recorded. A pool whose Buy shares are nearly gone shows more; a day's price
/// and the mean are held to this so that thirty of them add up inside 128 bits.
pub const PRICE_MOST: Amount = 1_000_000_000_000_000_000_000_000_000_000_000;

/// `a * b / d`, rounded up. `None` when `d` is zero or the result does not fit.
fn ceil_mul_div(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    let floor = checked_mul_div(a, b, d)?;
    if cmp_products(floor, d, a, b) == Ordering::Less {
        floor.checked_add(1)
    } else {
        Some(floor)
    }
}

/// The MINE of one unit of notional's set at a floor, rounded down.
pub fn set_of(floor: Amount) -> Amount {
    SCALE.checked_div(floor).unwrap_or(0)
}

/// The price a pool shows: `floor * (buy + sell) / buy`, rounded down and held to `PRICE_MOST`.
/// With no Buy shares there is no price, and the floor is returned.
pub fn price_of(floor: Amount, buy: Amount, sell: Amount) -> Amount {
    if buy == 0 {
        return floor;
    }
    match buy
        .checked_add(sell)
        .and_then(|all| checked_mul_div(floor, all, buy))
    {
        Some(price) => price.min(PRICE_MOST),
        None => PRICE_MOST,
    }
}

/// What a share is worth in MINE at a price, rounded up: a Sell share `SCALE / price`, held to
/// its set, and a Buy share the rest of the set. A session key's close counts this against its
/// limit (`keys.rs`).
pub fn worth(side: Side, shares: Amount, set: Amount, floor: Amount, price: Amount) -> Amount {
    let all = shares.saturating_mul(set);
    let sell = ceil_mul_div(shares, SCALE, price.max(floor).max(1))
        .unwrap_or(Amount::MAX)
        .min(all);
    match side {
        Side::Sell => sell,
        // A Buy share's part is rounded up too: the Sell share's part rounded down.
        Side::Buy => {
            all - checked_mul_div(shares, SCALE, price.max(floor).max(1))
                .unwrap_or(Amount::MAX)
                .min(all)
        }
    }
}

/// What opening a position does: MINE in, shares out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opening {
    /// The fee, to the maker: a part of `cost`, on top of it, rounded down.
    pub fee: Amount,
    /// The sets minted.
    pub sets: Amount,
    /// The MINE that goes into the pot: `sets` whole sets. What the account pays is this and
    /// the fee; what is left of the offer is not taken.
    pub cost: Amount,
    /// The shares of the side opened that the account receives: one from each set, and what the
    /// pool gives for the other.
    pub shares: Amount,
    /// The pool's Buy shares after.
    pub pool_buy: Amount,
    /// The pool's Sell shares after.
    pub pool_sell: Amount,
}

/// Opens a position against a pool: `offered` MINE mints whole sets, the shares of the other
/// side go into the pool, and the pool gives shares of the side opened so that its product does
/// not fall. `None` if the pool has an empty side, the offer mints no set, or a sum does not fit.
///
/// The pool never ends with an empty side: the side it gives from keeps `ceil(buy * sell /
/// other)`, which is at least one.
pub fn open(
    pool_buy: Amount,
    pool_sell: Amount,
    set: Amount,
    side: Side,
    offered: Amount,
    fee_bps: u32,
) -> Option<Opening> {
    if pool_buy == 0 || pool_sell == 0 || set == 0 {
        return None;
    }
    // The fee is charged on what is taken, on top of it: the sets are what the offer covers
    // with its fee, and the fee is that part of their MINE, rounded down.
    let keeps = crate::num::BPS + Amount::from(fee_bps);
    let sets = checked_mul_div(offered, crate::num::BPS, keeps)? / set;
    if sets == 0 {
        return None;
    }
    let cost = sets.checked_mul(set)?;
    let fee = part(cost, fee_bps);
    // The pool takes `sets` shares of the other side and keeps its product.
    let (gives, takes) = match side {
        Side::Buy => (pool_buy, pool_sell),
        Side::Sell => (pool_sell, pool_buy),
    };
    let takes_after = takes.checked_add(sets)?;
    let gives_after = ceil_mul_div(gives, takes, takes_after)?;
    let shares = sets.checked_add(gives - gives_after)?;
    let (pool_buy, pool_sell) = match side {
        Side::Buy => (gives_after, takes_after),
        Side::Sell => (takes_after, gives_after),
    };
    Some(Opening {
        fee,
        sets,
        cost,
        shares,
        pool_buy,
        pool_sell,
    })
}

/// What closing shares does: shares in, MINE out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closing {
    /// The sets taken back out of the pot.
    pub sets: Amount,
    /// Their MINE.
    pub gross: Amount,
    /// The fee, to the maker: a part of `gross`, rounded down.
    pub fee: Amount,
    /// The pool's Buy shares after.
    pub pool_buy: Amount,
    /// The pool's Sell shares after.
    pub pool_sell: Amount,
}

/// Closes `shares` of one side against a pool: some are sold to the pool for shares of the other
/// side, and each pair is a set, whose MINE comes back. The sets taken back are the most `y`
/// for which the pool's product does not fall: `(other - y) * (same + shares - y) >= other *
/// same`, with at least one share left on the side the pool gives from. `None` if the pool has an
/// empty side or a sum does not fit.
pub fn close(
    pool_buy: Amount,
    pool_sell: Amount,
    set: Amount,
    side: Side,
    shares: Amount,
    fee_bps: u32,
) -> Option<Closing> {
    if pool_buy == 0 || pool_sell == 0 || shares == 0 {
        return None;
    }
    let (same, other) = match side {
        Side::Buy => (pool_buy, pool_sell),
        Side::Sell => (pool_sell, pool_buy),
    };
    let grown = same.checked_add(shares)?;
    // The product falls as `y` grows, so the most `y` is found by halving. `y = 0` always holds.
    let (mut low, mut high) = (0, shares.min(other - 1));
    while low < high {
        let y = low + (high - low).div_ceil(2);
        if cmp_products(other - y, grown - y, other, same) == Ordering::Less {
            high = y - 1;
        } else {
            low = y;
        }
    }
    let sets = low;
    let gross = sets.checked_mul(set)?;
    let (pool_buy, pool_sell) = match side {
        Side::Buy => (grown - sets, other - sets),
        Side::Sell => (other - sets, grown - sets),
    };
    Some(Closing {
        sets,
        gross,
        fee: part(gross, fee_bps),
        pool_buy,
        pool_sell,
    })
}

/// What `shares` Sell shares are paid at expiry: `shares * SCALE / price`, rounded down, and
/// never more than their sets. A price under the floor counts as the floor.
pub fn sell_pay(shares: Amount, set: Amount, floor: Amount, price: Amount) -> Amount {
    let all = shares.saturating_mul(set);
    checked_mul_div(shares, SCALE, price.max(floor).max(1))
        .unwrap_or(Amount::MAX)
        .min(all)
}

/// What `shares` Buy shares are paid at expiry: their sets less what as many Sell shares take,
/// that rounded up, so this is rounded down. Never less than nothing.
pub fn buy_pay(shares: Amount, set: Amount, floor: Amount, price: Amount) -> Amount {
    let all = shares.saturating_mul(set);
    all - ceil_mul_div(shares, SCALE, price.max(floor).max(1))
        .unwrap_or(Amount::MAX)
        .min(all)
}

/// A day's price from its two sums: the notional traded times `SCALE` over the MINE notional,
/// rounded down and held to `PRICE_MOST`. `None` for a day with no trade.
pub fn day_price(units: Amount, mine: Amount) -> Option<Amount> {
    if units == 0 || mine == 0 {
        return None;
    }
    Some(
        checked_mul_div(units, SCALE, mine)
            .unwrap_or(PRICE_MOST)
            .min(PRICE_MOST),
    )
}

/// The plain mean of daily prices, rounded down, and never under the floor. With no price it
/// is `otherwise`.
/// The plain arithmetic mean of the recorded daily prices, or `otherwise` when none have
/// closed yet. Never below `floor`.
pub fn mean(prices: &[Amount], floor: Amount, otherwise: Amount) -> Amount {
    if prices.is_empty() {
        return otherwise.max(floor);
    }
    let mut sum: Amount = 0;
    for price in prices {
        sum = sum.saturating_add((*price).min(PRICE_MOST));
    }
    (sum / prices.len() as Amount).max(floor)
}

/// Robust integer median of the recorded daily prices, or `otherwise` when empty. Never below
/// `floor` (`ndf_fixing_manipulation`, Fix 8).
pub fn median_price(prices: &[Amount], floor: Amount, otherwise: Amount) -> Amount {
    if prices.is_empty() {
        return otherwise.max(floor);
    }
    let mut sorted: Vec<Amount> = prices.iter().map(|p| (*p).min(PRICE_MOST)).collect();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    let raw = if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] / 2).saturating_add(sorted[mid] / 2)
            + ((sorted[mid - 1] % 2) + (sorted[mid] % 2)) / 2
    } else {
        sorted[mid]
    };
    raw.max(floor)
}

/// The result of a step of the forward's bookkeeping. An arithmetic failure is `FwdFault`:
/// the caller undoes the step whole (`guarded`), so no validator stops and every validator
/// refuses alike.
type Res<T> = Result<T, Refusal>;

fn cadd(a: Amount, b: Amount) -> Res<Amount> {
    a.checked_add(b).ok_or(Refusal::FwdFault)
}

fn csub(a: Amount, b: Amount) -> Res<Amount> {
    a.checked_sub(b).ok_or(Refusal::FwdFault)
}

fn cmul(a: Amount, b: Amount) -> Res<Amount> {
    a.checked_mul(b).ok_or(Refusal::FwdFault)
}

fn cmul_div(a: Amount, b: Amount, d: Amount) -> Res<Amount> {
    checked_mul_div(a, b, d).ok_or(Refusal::FwdFault)
}

/// Whether `price` is within `bps` basis points of `reference`, either way.
pub fn in_band(price: Amount, reference: Amount, bps: u32) -> bool {
    let apart = price.abs_diff(reference);
    cmp_products(apart, crate::num::BPS, reference, bps as Amount) != Ordering::Greater
}

/// The price one trade was made at, from what it moved: the notional over its MINE notional,
/// as a day's price is. `None` where the trade moved no MINE notional.
pub fn fill_price(side: Side, shares: Amount, set: Amount, mine: Amount) -> Option<Amount> {
    let notional = match side {
        Side::Sell => mine,
        Side::Buy => shares.checked_mul(set)?.checked_sub(mine)?,
    };
    day_price(shares, notional)
}

/// The state's own forward: everything below moves MINE.
impl State {
    /// Whether a contract is open and its pool can be traded with.
    pub fn forward_live(&self) -> bool {
        let f = &self.forward;
        f.open && f.pool_buy > 0 && f.pool_sell > 0
    }

    /// The price the pool shows now.
    pub fn forward_price(&self) -> Amount {
        let f = &self.forward;
        price_of(f.floor, f.pool_buy, f.pool_sell)
    }

    /// The price nobody can set in a block: the last closed day's, or before the contract's
    /// first day has closed the price it was listed at. The maker deepens its pool and the
    /// floor steps only while the pool shows a price near it.
    pub fn forward_reference(&self) -> Amount {
        let f = &self.forward;
        f.prices.last().copied().unwrap_or(f.listed)
    }

    /// The forward's day a time falls in, counted from genesis.
    pub fn forward_day_at(&self, time_ms: u64) -> u64 {
        time_ms.saturating_sub(self.params.genesis_ms) / self.params.forward.day_ms.max(1)
    }

    /// The forward's days left before the open contract expires.
    pub fn forward_days_left(&self) -> u64 {
        let p = &self.params.forward;
        let f = &self.forward;
        if p.life_days > 0 {
            (f.opened_day + p.life_days).saturating_sub(f.day)
        } else {
            let ends_ms = self.ending_epoch().saturating_mul(self.params.epoch_ms);
            (ends_ms / p.day_ms.max(1)).saturating_sub(f.day)
        }
    }

    /// What a session key's close of `shares` counts against its limit: the shares' worth at
    /// the pool's price or the last day's, whichever makes them worth more. A price is dear to
    /// move for a whole day and cheap to move for a block, so a thief who moves the pool to make
    /// the shares look cheap does not close more of them inside the limit.
    pub fn forward_worth(&self, side: Side, shares: Amount) -> Amount {
        let f = &self.forward;
        let now = worth(side, shares, f.set, f.floor, self.forward_price());
        match f.prices.last() {
            Some(last) => now.max(worth(side, shares, f.set, f.floor, *last)),
            None => now,
        }
    }
}

/// What a step of the forward's bookkeeping may change, as it stood before the step: the
/// forward itself, the rewards, the rule-bound accounts, one account with its position, and
/// the settled records the step can reach. Putting it back undoes the step.
struct Saved {
    forward: crate::state::Forward,
    rewards: Amount,
    rule: [Amount; 17],
    mm_ndf_buy: Amount,
    mm_ndf_sell: Amount,
    ndf_guard: crate::quoting_vault::NdfVwapGuard,
    account: Option<(AccountId, Option<crate::state::Account>)>,
    position: Option<(AccountId, Option<Position>)>,
    records: Vec<(u32, Option<Settled>)>,
    effects: usize,
}

impl Saved {
    fn of(s: &State, who: Option<AccountId>, effects: &[Effect]) -> Saved {
        let position = who.map(|id| (id, s.positions.get(&id).copied()));
        // The records a step can change: the open contract's (a settlement writes it) and the
        // one the account's position is of (a payment draws on it).
        let mut contracts = vec![s.forward.contract];
        if let Some((_, Some(pos))) = position {
            if pos.contract != s.forward.contract {
                contracts.push(pos.contract);
            }
        }
        Saved {
            forward: s.forward.clone(),
            rewards: s.rewards,
            rule: s.rule,
            mm_ndf_buy: s.mm_guard.ndf_buy,
            mm_ndf_sell: s.mm_guard.ndf_sell,
            ndf_guard: s.ndf_guard.clone(),
            account: who.map(|id| (id, s.accounts.get(&id).cloned())),
            position,
            records: contracts
                .into_iter()
                .map(|c| (c, s.settled.get(&c).copied()))
                .collect(),
            effects: effects.len(),
        }
    }

    fn restore(self, s: &mut State, effects: &mut Vec<Effect>) {
        s.forward = self.forward;
        s.rewards = self.rewards;
        s.rule = self.rule;
        s.mm_guard.ndf_buy = self.mm_ndf_buy;
        s.mm_guard.ndf_sell = self.mm_ndf_sell;
        s.ndf_guard = self.ndf_guard;
        if let Some((id, Some(account))) = self.account {
            s.accounts.insert(id, account);
        }
        if let Some((id, position)) = self.position {
            match position {
                Some(position) => s.positions.insert(id, position),
                None => s.positions.remove(&id),
            };
        }
        for (contract, record) in self.records {
            match record {
                Some(record) => s.settled.insert(contract, record),
                None => s.settled.remove(&contract),
            };
        }
        effects.truncate(self.effects);
    }
}

/// The forward's cheap invariants, the ones that need no walk of the accounts: the pot is the
/// sets outstanding and what is owed; every set has one Buy and one Sell share; the pool has
/// both sides or neither; neither the maker nor the bank holds a set as shares; and a position
/// a transaction touched is of one side and at the contract's set. They are checked, in every
/// build, after every step of the forward's bookkeeping, and a step that breaks one is undone.
fn sound(s: &State, who: Option<AccountId>) -> bool {
    let f = &s.forward;
    let pot = f
        .sets
        .checked_mul(f.set)
        .and_then(|v| v.checked_add(f.owed));
    let buy = [
        f.held_buy,
        f.pool_buy,
        f.kept_buy,
        f.bank.buy,
        s.mm_guard.ndf_buy,
    ]
    .iter()
    .try_fold(0 as Amount, |sum, v| sum.checked_add(*v));
    let sell = [
        f.held_sell,
        f.pool_sell,
        f.kept_sell,
        f.bank.sell,
        s.mm_guard.ndf_sell,
    ]
    .iter()
    .try_fold(0 as Amount, |sum, v| sum.checked_add(*v));
    let position = who.and_then(|id| s.positions.get(&id)).is_none_or(|pos| {
        (pos.buy == 0 || pos.sell == 0)
            && (pos.buy > 0 || pos.sell > 0)
            && (pos.contract != f.contract || !f.open || pos.set == f.set)
    });
    pot == Some(f.pot)
        && buy == Some(f.sets)
        && sell == Some(f.sets)
        && (f.pool_buy == 0) == (f.pool_sell == 0)
        && (f.kept_buy == 0 || f.kept_sell == 0)
        && (f.bank.buy == 0 || f.bank.sell == 0)
        && (s.mm_guard.ndf_buy == 0 || s.mm_guard.ndf_sell == 0)
        && (f.open || (f.sets == 0 && f.pot == 0))
        && position
}

/// Carries out one step of the forward's bookkeeping, or leaves the state exactly as it was:
/// if the step refuses, if a sum in it does not fit or would go below nothing, or if it leaves
/// a cheap invariant broken, everything it changed is put back and the refusal is returned.
/// `who` is the one account the step may touch. A transaction's pool may not lose product.
fn guarded(
    s: &mut State,
    who: Option<AccountId>,
    effects: &mut Vec<Effect>,
    step: impl FnOnce(&mut State, &mut Vec<Effect>) -> Res<()>,
) -> Res<()> {
    let saved = Saved::of(s, who, effects);
    let pool = (s.forward.pool_buy, s.forward.pool_sell);
    let done = step(s, effects).and_then(|()| {
        let f = &s.forward;
        let kept = who.is_none()
            || cmp_products(f.pool_buy, f.pool_sell, pool.0, pool.1) != Ordering::Less;
        if kept && sound(s, who) {
            Ok(())
        } else {
            Err(Refusal::FwdFault)
        }
    });
    if done.is_err() {
        saved.restore(s, effects);
    }
    done
}

/// Views the NDF house maker backing through the shared bankruptcy-remote [`Vault`] interface.
pub fn as_vault(f: &Forward) -> Vault {
    Vault {
        allocation: f.vault_allocation,
        backing: f.maker,
        income: f.vault_income,
        paid: f.vault_paid,
        distributed: f.vault_distributed,
        reserved: f.open_profit,
        queue_debt: f.queue_debt,
        queue_head: f.queue_head,
        queue_tail: f.queue_tail,
        status: f.vault_status,
    }
}

/// Writes a mutated [`Vault`] back into the NDF house fields on [`Forward`].
fn sync_vault(f: &mut Forward, v: Vault) {
    f.vault_allocation = v.allocation;
    f.maker = v.backing;
    f.vault_income = v.income;
    f.vault_paid = v.paid;
    f.vault_distributed = v.distributed;
    f.open_profit = v.reserved;
    f.queue_debt = v.queue_debt;
    f.queue_head = v.queue_head;
    f.queue_tail = v.queue_tail;
    f.vault_status = v.status;
}

/// Net equity of the NDF house maker vault (`maker` less unpaid FIFO claims, floored at zero).
pub fn equity(s: &State) -> Amount {
    as_vault(&s.forward).equity()
}

/// Risk capacity `K = max(k_min, equity)` used to size NDF house exposure caps.
pub fn capacity(s: &State) -> Amount {
    as_vault(&s.forward).capacity(s.params.forward.k_min)
}

/// Total NDF house backing across maker cash, maker pool deployment, and bank cash.
pub fn total_backing(f: &Forward) -> Amount {
    add(add(f.maker, f.pool_in), f.bank.mine)
}

/// Read-only bankruptcy-remote telemetry snapshot of the NDF house vault.
///
/// `reserved` reports `open_profit + pool_in` (all NDF house capital committed to open obligations
/// and active AMM sets).
pub fn vault_snapshot(s: &State) -> VaultSnapshot {
    let mut snap = as_vault(&s.forward).snapshot(&s.fwd_queue);
    snap.reserved = add(snap.reserved, s.forward.pool_in);
    snap
}

/// Drains free NDF maker backing into `State::fwd_queue` in strict FIFO order (oldest first,
/// partial head payments allowed). Upon return, either `queue_debt == 0` or `maker == 0`.
fn harvest(s: &mut State, effects: &mut Vec<Effect>) {
    let mut v = as_vault(&s.forward);
    let mut payouts = Vec::new();
    v.harvest(&mut s.fwd_queue, |entry, account, amount| {
        payouts.push((entry, account, amount));
    });
    sync_vault(&mut s.forward, v);
    for (entry, account, amount) in payouts {
        s.credit_winnings(account, amount);
        effects.push(Effect::FwdQueuePaid {
            entry,
            account,
            amount,
        });
    }
}

/// Makes the first contract at genesis: the maker's pool at the opening price, with the floor at
/// half. Funded from `pool_mine` (35M MINE, the NDF/TRADE house bucket under D-304 revised); what
/// remains after the maker, the bank and the rewards sits in `RuleAccount::MarketReserve`.
pub(crate) fn genesis(s: &mut State) {
    let p = s.params.forward;
    if !p.on() {
        return;
    }
    s.forward.maker = p.maker_mine;
    s.forward.vault_allocation = p.maker_mine;
    s.forward.vault_status = VaultStatus::Active;
    s.forward.bank.mine = p.bank_mine;
    s.rewards = p.reward_mine;
    let kept = s.params.pool_mine - p.maker_mine - p.bank_mine - p.reward_mine;
    s.rule_add(RuleAccount::MarketReserve, kept);
    let mut none = Vec::new();
    // `Params::check` requires a maker that can make the first pool.
    let _ = list(s, p.open_price, &mut none);
}

/// The depth the schedule gives now: a part of all MINE mined by work, inside its two bounds
/// (GDD 9.5, "Depth follows the supply").
fn depth_target(s: &State) -> Amount {
    let p = &s.params.forward;
    part(s.supply.mined, p.depth_bps).clamp(p.depth_least, p.depth_most)
}

/// The most MINE the maker may still put into the pool: two fifths of what it holds, counting
/// what is in the pool already.
fn maker_room(s: &State) -> Amount {
    let f = &s.forward;
    let holds = f.maker.saturating_add(f.pool_in);
    part(holds, s.params.forward.maker_most_bps).saturating_sub(f.pool_in)
}

/// The maker turns every Buy and Sell share it holds outside the pool as a pair back into MINE.
fn maker_pairs(s: &mut State) -> Res<()> {
    let f = &mut s.forward;
    let pairs = f.kept_buy.min(f.kept_sell);
    if pairs == 0 {
        return Ok(());
    }
    let back = cmul(pairs, f.set)?;
    f.kept_buy -= pairs;
    f.kept_sell -= pairs;
    f.sets = csub(f.sets, pairs)?;
    f.pot = csub(f.pot, back)?;
    f.maker = cadd(f.maker, back)?;
    f.maker_from_pot = cadd(f.maker_from_pot, back)?;
    Ok(())
}

/// The maker puts `mine` more into sets and adds them to the pool at the pool's own ratio (or,
/// for an empty pool, at the ratio that shows `price`). The shares that do not fit the ratio it
/// keeps. Returns the MINE put in.
fn deepen(s: &mut State, mine: Amount, price: Amount) -> Res<Amount> {
    let mine = mine.min(maker_room(s)).min(s.forward.maker);
    let f = &mut s.forward;
    if f.set == 0 {
        return Ok(0);
    }
    let sets = mine / f.set;
    if sets == 0 {
        return Ok(0);
    }
    let cost = cmul(sets, f.set)?;
    // The ratio to add in: the pool's own, or for a new pool the one that shows `price`:
    // `buy / (buy + sell) = floor / price`.
    let (ratio_buy, ratio_sell) = if f.pool_buy > 0 && f.pool_sell > 0 {
        (f.pool_buy, f.pool_sell)
    } else {
        (f.floor, csub(price.max(cadd(f.floor, 1)?), f.floor)?)
    };
    let (more_buy, more_sell) = if ratio_buy <= ratio_sell {
        (cmul_div(sets, ratio_buy, ratio_sell)?.max(1), sets)
    } else {
        (sets, cmul_div(sets, ratio_sell, ratio_buy)?.max(1))
    };
    f.maker = csub(f.maker, cost)?;
    f.maker_to_pot = cadd(f.maker_to_pot, cost)?;
    f.pot = cadd(f.pot, cost)?;
    f.sets = cadd(f.sets, sets)?;
    f.pool_buy = cadd(f.pool_buy, more_buy)?;
    f.pool_sell = cadd(f.pool_sell, more_sell)?;
    f.kept_buy = cadd(f.kept_buy, csub(sets, more_buy)?)?;
    f.kept_sell = cadd(f.kept_sell, csub(sets, more_sell)?)?;
    f.pool_in = cadd(f.pool_in, cost)?;
    maker_pairs(s)?;
    Ok(cost)
}

/// Lists a contract that opens at `price` with its floor at half, and makes the maker's pool
/// with the depth the schedule gives. A new contract's first pool is the one pool made whole
/// in a block: its price is the rule's (the opening price, or the last settlement), not one a
/// trade set. If the maker can make no pool, no contract is listed and nothing changes: the
/// listing is tried again on the next of the forward's days.
fn list(s: &mut State, price: Amount, effects: &mut Vec<Effect>) -> Res<bool> {
    let was = s.forward.clone();
    let floor = (price / 2).clamp(1, FLOOR_MOST);
    let day = s.forward_day_at(s.time_ms);
    let f = &mut s.forward;
    f.contract = f.contract.checked_add(1).ok_or(Refusal::FwdFault)?;
    f.open = true;
    f.opened_day = day;
    f.day = day;
    f.floor = floor;
    f.set = set_of(floor);
    f.listed = cmul(floor, 2)?;
    f.steps = 0;
    f.step_days = 0;
    f.step_due = false;
    f.doubled = false;
    f.pool_in = 0;
    f.depth_due = 0;
    f.day_units = 0;
    f.day_mine = 0;
    f.day_twap_sum = 0;
    f.day_twap_count = 0;
    f.prices.clear();
    let depth = depth_target(s);
    // Twice the floor: both sides of the pool are equal.
    let listed = s.forward.listed;
    let put = deepen(s, depth, listed)?;
    if put == 0 || !s.forward_live() {
        s.forward = was;
        s.forward.open = false;
        return Ok(false);
    }
    effects.push(Effect::FwdListed {
        contract: s.forward.contract,
        floor,
        depth: put,
    });
    Ok(true)
}

/// MINE that returns to the maker from a settled contract's rounding dust: to its vault (paying
/// any queued claims FIFO first via `harvest`), or once incubation has ended and the claims queue
/// is clear to the protocol's liquidity.
fn maker_gets(s: &mut State, mine: Amount) -> Res<()> {
    s.forward.maker_from_pot = cadd(s.forward.maker_from_pot, mine)?;
    if s.ending.done && s.forward.queue_debt == 0 {
        s.forward.vault_distributed = cadd(s.forward.vault_distributed, mine)?;
        let i = RuleAccount::Liquidity.index();
        s.rule[i] = cadd(s.rule[i], mine)?;
    } else {
        s.forward.maker = cadd(s.forward.maker, mine)?;
    }
    Ok(())
}

/// Adds ordinary MINE to an account that exists, by the same rule as `State::credit`.
fn pay_account(s: &mut State, who: AccountId, mine: Amount) -> Res<()> {
    let epoch = s.epoch;
    let account = s.accounts.get_mut(&who).ok_or(Refusal::FwdFault)?;
    // `Account::receive` adds with a panic on overflow: checked here first.
    cadd(account.mine, mine)?;
    account.receive(epoch, mine);
    Ok(())
}

/// Pays an account what the forward owes it: for the open contract, the MINE between the floors
/// for each Buy share it held through a step; for a contract that has settled, that and every
/// share's payout, and the position is gone. Returns what was paid.
///
/// A position of the open contract always leaves here at the contract's set, whether or not
/// anything was owed: a position that held only Sell shares through a step is owed nothing, and
/// if it kept the old set, Buy shares added to it later would be paid a step they never held
/// through, out of what other accounts are owed.
fn collect(s: &mut State, who: AccountId) -> Res<Amount> {
    let Some(pos) = s.positions.get(&who).copied() else {
        return Ok(0);
    };
    if pos.contract == s.forward.contract && s.forward.open {
        let f = &mut s.forward;
        let due = cmul(pos.buy, csub(pos.set, f.set)?)?;
        f.owed = csub(f.owed, due)?;
        f.pot = csub(f.pot, due)?;
        let set = f.set;
        if let Some(pos) = s.positions.get_mut(&who) {
            pos.set = set;
        }
        if due > 0 {
            pay_account(s, who, due)?;
        }
        return Ok(due);
    }
    let Some(record) = s.settled.get(&pos.contract).copied() else {
        return Ok(0);
    };
    let stepped = cmul(pos.buy, csub(pos.set, record.set)?)?;
    let paid = cadd(
        stepped,
        cadd(
            buy_pay(pos.buy, record.set, record.floor, record.price),
            sell_pay(pos.sell, record.set, record.floor, record.price),
        )?,
    )?;
    let left = Settled {
        buy: csub(record.buy, pos.buy)?,
        sell: csub(record.sell, pos.sell)?,
        owed: csub(record.owed, stepped)?,
        pot: csub(record.pot, paid)?,
        ..record
    };
    s.positions.remove(&who);
    if left.buy == 0 && left.sell == 0 {
        // The last position is paid: what rounding left goes to the maker.
        s.settled.remove(&pos.contract);
        maker_gets(s, left.pot)?;
    } else {
        s.settled.insert(pos.contract, left);
    }
    if paid > 0 {
        pay_account(s, who, paid)?;
    }
    Ok(paid)
}

/// `collect`, with its effect.
fn pay_out(s: &mut State, who: AccountId, effects: &mut Vec<Effect>) -> Res<()> {
    let paid = collect(s, who)?;
    if paid > 0 {
        effects.push(Effect::FwdPaid {
            account: who,
            mine: paid,
        });
    }
    Ok(())
}

/// Whether an account may open a new position on the forward: a contract is open, the NDF house
/// vault is active (not winding down or retired), and the account is not a project key.
fn may_open(s: &State, who: &AccountId) -> Res<()> {
    if !s.forward_live() || !s.forward.vault_status.is_active() {
        return Err(Refusal::FwdShut);
    }
    if s.is_project_key(who) {
        return Err(Refusal::NotAllowed);
    }
    Ok(())
}

/// Whether an account may close an existing position on the forward: always allowed while a
/// contract is live, even during wind-down (close-only).
fn may_close(s: &State, who: &AccountId) -> Res<()> {
    if !s.forward_live() {
        return Err(Refusal::FwdShut);
    }
    if s.is_project_key(who) {
        return Err(Refusal::NotAllowed);
    }
    Ok(())
}

/// The account's position in the open contract, made empty if it has none.
fn position(s: &mut State, who: AccountId) -> Res<&mut Position> {
    let (contract, set) = (s.forward.contract, s.forward.set);
    if !s.positions.contains_key(&who) {
        s.positions.insert(
            who,
            Position {
                contract,
                buy: 0,
                sell: 0,
                set,
            },
        );
    }
    s.positions.get_mut(&who).ok_or(Refusal::FwdFault)
}

/// Adds a trade to the day's sums (GDD 9.5 + Fable V4.2 R17 volume-weighted daily fixing).
fn count(s: &mut State, side: Side, shares: Amount, mine: Amount) {
    let f = &mut s.forward;
    let sample = price_of(f.floor, f.pool_buy, f.pool_sell);
    let weight = mine.max(1);
    let (p_hi, p_lo) = crate::num::mul_wide(sample, weight);
    let (lo, c1) = f.day_twap_sum.overflowing_add(p_lo);
    let (hi, c2) = f.day_twap_sum_hi.overflowing_add(p_hi);
    let (hi, c3) = hi.overflowing_add(u128::from(c1));
    if c2 || c3 {
        f.day_twap_sum_hi = u128::MAX;
        f.day_twap_sum = u128::MAX;
    } else {
        f.day_twap_sum_hi = hi;
        f.day_twap_sum = lo;
    }
    f.day_twap_weight = f.day_twap_weight.saturating_add(weight);
    f.day_twap_count = f.day_twap_count.saturating_add(1);
    f.day_units = f.day_units.saturating_add(shares);
    let notional = match side {
        // A Sell share costs `1 / K`: the MINE paid for it.
        Side::Sell => mine,
        // A Buy share costs its set less `1 / K`.
        Side::Buy => shares.saturating_mul(f.set).saturating_sub(mine),
    };
    f.day_mine = f.day_mine.saturating_add(notional);
}

/// Routes a forward trading fee: under D-495, sends 100% through the 50/50 fee router
/// (`StakeToken::Perp` / `StakeToken::Mine`) with zero burn. Legacy mode burns `fee_burn_bps` and
/// credits the remainder to the NDF maker vault (`maker`, `vault_income`).
fn book_fee(s: &mut State, fee: Amount, effects: &mut Vec<Effect>) -> Res<()> {
    if fee == 0 {
        return Ok(());
    }
    if s.params.fee_router_enabled {
        crate::fee_router::route(s, crate::types::StakeToken::Perp, fee, effects)?;
        return Ok(());
    }
    let burn = part(fee, s.params.fee_burn_bps);
    let keep = csub(fee, burn)?;
    if keep > 0 {
        s.forward.maker = cadd(s.forward.maker, keep)?;
        s.forward.vault_income = cadd(s.forward.vault_income, keep)?;
    }
    if burn > 0 {
        s.supply.burned = cadd(s.supply.burned, burn)?;
        effects.push(Effect::FeeBurned {
            source: crate::effect::FeeBurnSource::Forward,
            amount: burn,
        });
    }
    Ok(())
}

/// An account opens a position: it posts MINE, which mints whole sets, and takes shares of one
/// side. Nothing moves unless it receives at least `least` shares. The fee is the maker's.
pub(crate) fn trade(
    s: &mut State,
    who: AccountId,
    side: Side,
    mine: Amount,
    least: Amount,
    effects: &mut Vec<Effect>,
) -> Res<()> {
    let mut routed_fee: Amount = 0;
    guarded(s, Some(who), effects, |s, effects| {
        may_open(s, &who)?;
        if mine == 0 {
            return Err(Refusal::ZeroAmount);
        }
        let f = &s.forward;
        let opening = open(
            f.pool_buy,
            f.pool_sell,
            f.set,
            side,
            mine,
            s.params.swap_fee_bps,
        )
        .ok_or(Refusal::FwdTooSmall)?;
        if opening.cost < s.params.forward.min_trade {
            return Err(Refusal::FwdTooSmall);
        }
        if opening.shares < least {
            return Err(Refusal::FwdUnmet);
        }
        let opposing = s
            .positions
            .get(&who)
            .filter(|pos| pos.contract == f.contract)
            .map_or(0, |pos| match side {
                Side::Buy => pos.sell,
                Side::Sell => pos.buy,
            });
        if s.params.forward.cap_gross_payout_at_twice_margin
            && opening.shares.saturating_sub(opening.sets) > opening.sets
        {
            // Each share can pay as much as a set. Covering an existing opposite position
            // takes risk off the book and must still be possible.
            if opening.shares > opposing {
                return Err(Refusal::FwdLimit);
            }
        }
        // NDF OI cap as a fraction of trailing eligible spot volume (`01-liquidity-bootstrap` #5).
        // Purely reducing an opposing position is always permitted.
        if s.ndf_guard.oi_cap_bps > 0 && opening.shares > opposing {
            let trailing_vol = s.ndf_guard.trailing_eligible_volume();
            let oi_cap = part(trailing_vol, s.ndf_guard.oi_cap_bps);
            let mid = price_of(f.floor, opening.pool_buy, opening.pool_sell);
            let net_add = opening.shares - opposing;
            let next_buy = match side {
                Side::Buy => add(f.held_buy, net_add),
                Side::Sell => f.held_buy.saturating_sub(opposing),
            };
            let next_sell = match side {
                Side::Sell => add(f.held_sell, net_add),
                Side::Buy => f.held_sell.saturating_sub(opposing),
            };
            let next_oi = add(
                buy_pay(next_buy, f.set, f.floor, mid),
                sell_pay(next_sell, f.set, f.floor, mid),
            );
            if next_oi > oi_cap {
                return Err(Refusal::FwdLimit);
            }
        }
        if s.params.forward.trade_cap_bps > 0 {
            let backing = total_backing(f).max(s.params.forward.k_min);
            if opening.cost > part(backing, s.params.forward.trade_cap_bps) {
                return Err(Refusal::FwdLimit);
            }
        }
        let taken = cadd(opening.cost, opening.fee)?;
        if s.accounts.get(&who).map_or(0, |a| a.mine) < taken {
            return Err(Refusal::Insufficient);
        }
        // What the forward already owes the account is paid before its position changes.
        pay_out(s, who, effects)?;
        s.debit(who, taken)?;
        let route_d495 = s.quoting_vault.enabled;
        let is_contracted = s.ndf_guard.is_contracted(&who);
        let f = &mut s.forward;
        f.pot = cadd(f.pot, opening.cost)?;
        f.sets = cadd(f.sets, opening.sets)?;
        f.pool_buy = opening.pool_buy;
        f.pool_sell = opening.pool_sell;
        if route_d495 {
            routed_fee = opening.fee;
        } else {
            book_fee(s, opening.fee, effects)?;
        }
        if !is_contracted {
            count(s, side, opening.shares, opening.cost);
        }
        let pos = position(s, who)?;
        match side {
            Side::Buy => pos.buy = cadd(pos.buy, opening.shares)?,
            Side::Sell => pos.sell = cadd(pos.sell, opening.shares)?,
        }
        // A Buy share and a Sell share held together are a set: its MINE comes back at once.
        let pairs = pos.buy.min(pos.sell);
        pos.buy -= pairs;
        pos.sell -= pairs;
        if pos.buy == 0 && pos.sell == 0 {
            s.positions.remove(&who);
        }
        let f = &mut s.forward;
        match side {
            Side::Buy => {
                f.held_buy = csub(cadd(f.held_buy, opening.shares)?, pairs)?;
                f.held_sell = csub(f.held_sell, pairs)?;
            }
            Side::Sell => {
                f.held_sell = csub(cadd(f.held_sell, opening.shares)?, pairs)?;
                f.held_buy = csub(f.held_buy, pairs)?;
            }
        }
        let back = cmul(pairs, f.set)?;
        f.sets = csub(f.sets, pairs)?;
        f.pot = csub(f.pot, back)?;
        if back > 0 {
            pay_account(s, who, back)?;
        }
        effects.push(Effect::FwdTraded {
            account: Some(who),
            side,
            opened: true,
            mine: opening.cost,
            shares: opening.shares,
            fee: opening.fee,
        });
        Ok(())
    })?;
    if routed_fee > 0 {
        crate::fee_split::route_fee(
            s,
            crate::fee_split::FeeProduct::Ndf,
            Some(crate::quoting_vault::QuotedMarket::Ndf),
            routed_fee,
            true,
            effects,
        );
    }
    harvest(s, effects);
    Ok(())
}

/// An account closes shares: the pool takes some for shares of the other side, each pair is a
/// set, and the sets' MINE comes back less the fee. Nothing moves unless it receives at least
/// `least` MINE.
pub(crate) fn close_shares(
    s: &mut State,
    who: AccountId,
    side: Side,
    shares: Amount,
    least: Amount,
    effects: &mut Vec<Effect>,
) -> Res<()> {
    let mut routed_fee: Amount = 0;
    guarded(s, Some(who), effects, |s, effects| {
        may_close(s, &who)?;
        if shares == 0 {
            return Err(Refusal::ZeroAmount);
        }
        let pos = s
            .positions
            .get(&who)
            .copied()
            .filter(|pos| pos.contract == s.forward.contract)
            .ok_or(Refusal::FwdNoPosition)?;
        let has = match side {
            Side::Buy => pos.buy,
            Side::Sell => pos.sell,
        };
        if has < shares {
            return Err(Refusal::FwdNoPosition);
        }
        let f = &s.forward;
        let closing = close(
            f.pool_buy,
            f.pool_sell,
            f.set,
            side,
            shares,
            s.params.swap_fee_bps,
        )
        .ok_or(Refusal::FwdTooSmall)?;
        // A close takes out at least the least a trade may, unless it closes the whole position.
        let small = closing.gross < s.params.forward.min_trade;
        if closing.sets == 0 || (small && shares < has) {
            return Err(Refusal::FwdTooSmall);
        }
        let out = csub(closing.gross, closing.fee)?;
        if out < least {
            return Err(Refusal::FwdUnmet);
        }
        pay_out(s, who, effects)?;
        let route_d495 = s.quoting_vault.enabled;
        let is_contracted = s.ndf_guard.is_contracted(&who);
        let f = &mut s.forward;
        f.pot = csub(f.pot, closing.gross)?;
        f.sets = csub(f.sets, closing.sets)?;
        f.pool_buy = closing.pool_buy;
        f.pool_sell = closing.pool_sell;
        match side {
            Side::Buy => f.held_buy = csub(f.held_buy, shares)?,
            Side::Sell => f.held_sell = csub(f.held_sell, shares)?,
        }
        if route_d495 {
            routed_fee = closing.fee;
        } else {
            book_fee(s, closing.fee, effects)?;
        }
        // The last of a position, under the least a trade may be, is not a price: one share
        // of rounding is too much of it. It does not enter the day's sums.
        if !small && !is_contracted {
            count(s, side, shares, closing.gross);
        }
        let pos = position(s, who)?;
        match side {
            Side::Buy => pos.buy = csub(pos.buy, shares)?,
            Side::Sell => pos.sell = csub(pos.sell, shares)?,
        }
        if pos.buy == 0 && pos.sell == 0 {
            s.positions.remove(&who);
        }
        pay_account(s, who, out)?;
        effects.push(Effect::FwdTraded {
            account: Some(who),
            side,
            opened: false,
            mine: closing.gross,
            shares,
            fee: closing.fee,
        });
        Ok(())
    })?;
    if routed_fee > 0 {
        crate::fee_split::route_fee(
            s,
            crate::fee_split::FeeProduct::Ndf,
            Some(crate::quoting_vault::QuotedMarket::Ndf),
            routed_fee,
            true,
            effects,
        );
    }
    harvest(s, effects);
    Ok(())
}

/// Pays `account` what the forward owes it, into its own balance. Anyone may ask, for any
/// account (`who` is the account paid, not the sender): nothing can be taken by it, and it is
/// how a settled contract's record is cleared when its holder does not come back.
pub(crate) fn claim(s: &mut State, who: AccountId, effects: &mut Vec<Effect>) -> Res<()> {
    guarded(s, Some(who), effects, |s, effects| {
        if !s.positions.contains_key(&who) {
            return Err(Refusal::FwdNoPosition);
        }
        pay_out(s, who, effects)
    })?;
    harvest(s, effects);
    if s.ending.done && s.forward.queue_debt == 0 && s.forward.maker > 0 {
        let surplus = s.forward.maker;
        s.forward.maker = 0;
        s.forward.vault_distributed = add(s.forward.vault_distributed, surplus);
        s.rule_add(RuleAccount::Liquidity, surplus);
    }
    Ok(())
}

/// What the bank's shares are worth in MINE at the pool's price, rounded down.
fn bank_worth(s: &State) -> Res<Amount> {
    let f = &s.forward;
    let all = cadd(f.pool_buy, f.pool_sell)?;
    if all == 0 {
        return Ok(0);
    }
    cadd(
        cmul_div(cmul(f.bank.buy, f.set)?, f.pool_sell, all)?,
        cmul_div(cmul(f.bank.sell, f.set)?, f.pool_buy, all)?,
    )
}

/// The bank's one trade of a period (GDD 9.5, "The bank", lines 1 to 8), drawn from the block's
/// own draw (`BlockInputs::seed`). Byte 0 keeps or flips the mood; bytes 1 to 16 draw the
/// direction. Returns whether it traded.
fn bank_trade(s: &mut State, value: &[u8; 32], effects: &mut Vec<Effect>) -> Res<bool> {
    if !s.forward_live() || !s.forward.vault_status.is_active() || s.forward.queue_debt > 0 {
        return Ok(false);
    }
    let p = s.params.forward;
    // Line 3: the mood persists with seven chances in eight.
    if value[0].is_multiple_of(s.params.bank_flip_one_in.max(1)) {
        s.forward.bank.busy = !s.forward.bank.busy;
    }
    let f = &s.forward;
    let busy = f.bank.busy;
    let net = bank_worth(s)?;
    let holds = cadd(f.bank.mine, net)?;
    if holds == 0 {
        return Ok(false);
    }
    // Line 5: even with nothing held; the chance of buying the side it holds less of rises in a
    // straight line to nine in ten when its net position is a fifth of what it holds.
    let full = part(holds, p.bank_lean_at_bps).max(1);
    let lean = cmul_div(net.min(full), p.bank_lean_bps as Amount, full)?;
    let mut draw = [0u8; 16];
    draw.copy_from_slice(&value[1..17]);
    let roll = u128::from_be_bytes(draw) % 10_000;
    let lesser = if f.bank.buy > f.bank.sell {
        Side::Sell
    } else {
        Side::Buy
    };
    let side = if roll < 5_000 + lean {
        lesser
    } else {
        match lesser {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        }
    };
    // Line 4: sized to move the price by a part, to the first order: for a move of `d`, a buy
    // mints `d (buy + sell) / 2` sets and a sell `d (buy + sell) buy / (2 sell)`. And never
    // more than a part of what the bank holds.
    let (move_bps, own_bps) = if busy {
        (p.bank_busy_bps, p.bank_own_busy_bps)
    } else {
        (p.bank_calm_bps, p.bank_own_calm_bps)
    };
    let half = part(cadd(f.pool_buy, f.pool_sell)?, move_bps) / 2;
    let sets = match side {
        Side::Buy => half,
        Side::Sell => cmul_div(half, f.pool_buy, f.pool_sell.max(1))?,
    };
    let wanted = sets.saturating_mul(f.set);
    // The fee is on top of the sets' MINE: the offer is the two, and a unit for its rounding.
    let offer = wanted
        .saturating_add(part(wanted, s.params.swap_fee_bps))
        .saturating_add(1)
        .min(part(holds, own_bps))
        .min(f.bank.mine);
    let Some(opening) = open(
        f.pool_buy,
        f.pool_sell,
        f.set,
        side,
        offer,
        s.params.swap_fee_bps,
    ) else {
        return Ok(false);
    };
    // Line 6: it pays the fee, and its trade is in the day's price like anyone's.
    let f = &mut s.forward;
    f.bank.mine = csub(f.bank.mine, cadd(opening.cost, opening.fee)?)?;
    f.pot = cadd(f.pot, opening.cost)?;
    f.sets = cadd(f.sets, opening.sets)?;
    f.pool_buy = opening.pool_buy;
    f.pool_sell = opening.pool_sell;
    match side {
        Side::Buy => f.bank.buy = cadd(f.bank.buy, opening.shares)?,
        Side::Sell => f.bank.sell = cadd(f.bank.sell, opening.shares)?,
    }
    // Line 7: a Buy share and a Sell share it holds together are a set, taken back at once.
    let pairs = f.bank.buy.min(f.bank.sell);
    let back = cmul(pairs, f.set)?;
    f.bank.buy -= pairs;
    f.bank.sell -= pairs;
    f.sets = csub(f.sets, pairs)?;
    f.pot = csub(f.pot, back)?;
    f.bank.mine = cadd(f.bank.mine, back)?;
    book_fee(s, opening.fee, effects)?;
    if !s.quoting_vault.enabled && !s.ndf_guard.use_spot_vwap {
        count(s, side, opening.shares, opening.cost);
    }
    effects.push(Effect::FwdTraded {
        account: None,
        side,
        opened: true,
        mine: opening.cost,
        shares: opening.shares,
        fee: opening.fee,
    });
    Ok(true)
}

/// The floor steps up (GDD 9.5, "The floor steps up"; decisions 109 and 124): to half the least
/// of the mean, the last day's price and the price the pool shows. Each Buy share is paid the
/// MINE between the two floors, the maker's and the bank's at once and an account's when it is
/// next touched; the maker takes its pool back, turns its pairs into MINE and makes a new pool
/// at the price showing, with the MINE the old pool had. It adds no depth here: what the
/// schedule still asks for is added slice by slice (`deepen_slice`).
///
/// It is carried out only in a block where the pool shows a price near the last closed day's
/// (`depth_band_bps`), so the price the pool is made again at is not one a block could set.
fn step_floor(s: &mut State, effects: &mut Vec<Effect>) -> Res<()> {
    let showing = s.forward_price();
    let f = &s.forward;
    let window = s.params.forward.window_days as usize;
    let mean_now = mean(
        &f.prices[f.prices.len().saturating_sub(window)..],
        f.floor,
        showing,
    );
    let last = f.prices.last().copied().unwrap_or(showing);
    let floor = (mean_now.min(last).min(showing) / 2).min(FLOOR_MOST);
    let set = set_of(floor);
    if floor <= f.floor || set >= f.set || set == 0 {
        s.forward.step_due = false;
        return Ok(());
    }
    let between = f.set - set;
    let had = f.pool_in;
    let f = &mut s.forward;
    // The maker takes its pool back.
    f.kept_buy = cadd(f.kept_buy, f.pool_buy)?;
    f.kept_sell = cadd(f.kept_sell, f.pool_sell)?;
    f.pool_buy = 0;
    f.pool_sell = 0;
    f.pool_in = 0;
    // Every Buy share is paid the MINE between the floors, and its set shrinks to match.
    let to_maker = cmul(f.kept_buy, between)?;
    let to_bank = cmul(f.bank.buy, between)?;
    let to_mm = cmul(s.mm_guard.ndf_buy, between)?;
    let to_accounts = cmul(f.held_buy, between)?;
    f.maker = cadd(f.maker, to_maker)?;
    f.maker_from_pot = cadd(f.maker_from_pot, to_maker)?;
    f.bank.mine = cadd(f.bank.mine, to_bank)?;
    f.owed = cadd(f.owed, to_accounts)?;
    f.pot = csub(f.pot, cadd(cadd(to_maker, to_bank)?, to_mm)?)?;
    f.floor = floor;
    f.set = set;
    f.steps += 1;
    f.step_days = 0;
    f.step_due = false;
    if to_mm > 0 {
        s.rule_add(RuleAccount::MarketMaker, to_mm);
    }
    maker_pairs(s)?;
    let put = deepen(s, had, showing)?;
    // What the schedule asks for beyond the old pool's MINE is added over the blocks to come.
    let target = depth_target(s);
    let f = &mut s.forward;
    f.depth_due = f.depth_due.max(target.saturating_sub(f.pool_in));
    effects.push(Effect::FwdStepped {
        floor,
        paid: cadd(cadd(cadd(to_maker, to_bank)?, to_mm)?, to_accounts)?,
        depth: put,
    });
    Ok(())
}

/// Settles the open contract (GDD 9.5, "Settlement"): fixes `S`, the plain mean of the last
/// daily prices, pays the maker's and the bank's shares at once, sets aside what the accounts'
/// shares can be paid at most, and returns the rest of the pot to the maker. Trading is closed.
/// Each account is paid when it, or anyone for it, next asks (`collect`).
fn settle(s: &mut State, effects: &mut Vec<Effect>) -> Res<()> {
    if !s.forward.open {
        return Ok(());
    }
    let showing = s.forward_price();
    let use_median = s.params.forward.use_median_fixing;
    let f = &mut s.forward;
    let price = if use_median {
        median_price(&f.prices, f.floor, showing).min(PRICE_MOST)
    } else {
        mean(&f.prices, f.floor, showing).min(PRICE_MOST)
    };
    // The maker takes its pool back; its shares and the bank's are paid like anyone's.
    f.kept_buy = cadd(f.kept_buy, f.pool_buy)?;
    f.kept_sell = cadd(f.kept_sell, f.pool_sell)?;
    f.pool_buy = 0;
    f.pool_sell = 0;
    f.pool_in = 0;
    let (set, floor) = (f.set, f.floor);
    let bank_paid = cadd(
        buy_pay(f.bank.buy, set, floor, price),
        sell_pay(f.bank.sell, set, floor, price),
    )?;
    let mm_paid = cadd(
        buy_pay(s.mm_guard.ndf_buy, set, floor, price),
        sell_pay(s.mm_guard.ndf_sell, set, floor, price),
    )?;
    // What the accounts' shares are paid at most: each account's payout rounds down, so the sum
    // of them is no more than the same rule on all their shares together.
    let reserved = cadd(
        f.owed,
        cadd(
            buy_pay(f.held_buy, set, floor, price),
            sell_pay(f.held_sell, set, floor, price),
        )?,
    )?;
    let maker_paid = csub(f.pot, cadd(cadd(bank_paid, mm_paid)?, reserved)?)?;
    let record = Settled {
        price,
        floor,
        set,
        buy: f.held_buy,
        sell: f.held_sell,
        owed: f.owed,
        pot: reserved,
    };
    let contract = f.contract;
    f.bank.mine = cadd(f.bank.mine, bank_paid)?;
    f.bank.buy = 0;
    f.bank.sell = 0;
    f.maker = cadd(f.maker, maker_paid)?;
    f.maker_from_pot = cadd(f.maker_from_pot, maker_paid)?;
    f.kept_buy = 0;
    f.kept_sell = 0;
    f.held_buy = 0;
    f.held_sell = 0;
    f.owed = 0;
    f.sets = 0;
    f.pot = 0;
    f.open = false;
    f.day_units = 0;
    f.day_mine = 0;
    f.day_twap_sum_hi = 0;
    f.day_twap_sum = 0;
    f.day_twap_weight = 0;
    f.day_twap_count = 0;
    f.depth_due = 0;
    f.step_due = false;
    f.step_days = 0;
    f.last_price = price;
    f.last_set = set;
    f.last_floor = floor;
    if record.buy == 0 && record.sell == 0 {
        // Nobody else held a share: nothing was set aside.
        f.maker = cadd(f.maker, record.pot)?;
        f.maker_from_pot = cadd(f.maker_from_pot, record.pot)?;
    } else {
        s.settled.insert(contract, record);
    }
    s.mm_guard.ndf_buy = 0;
    s.mm_guard.ndf_sell = 0;
    if mm_paid > 0 {
        s.rule_add(RuleAccount::MarketMaker, mm_paid);
    }
    effects.push(Effect::FwdSettled {
        contract,
        price,
        maker: maker_paid,
        bank: bank_paid,
        reserved,
    });
    Ok(())
}

/// One part of the forward's clock, carried out whole or not at all. A part that cannot be
/// carried out is reported and left as it was.
fn attempt(
    s: &mut State,
    effects: &mut Vec<Effect>,
    part: u8,
    step: impl FnOnce(&mut State, &mut Vec<Effect>) -> Res<()>,
) {
    if guarded(s, None, effects, step).is_err() {
        effects.push(Effect::FwdFaulted { part });
    }
}

/// The forward's clock, at the head of a block, before any of its transactions: the days that
/// closed since the last block, with what a closed day can set off (expiry and the next
/// listing, the floor's count toward a step, the depth the schedule asks for); then a step of
/// the floor that is due, one slice of depth, and the bank's trade if this is its block.
///
/// Each part is carried out whole or not at all (`guarded`). A part that cannot be carried out
/// is reported and left for the next block: no failure here can stop a block.
pub(crate) fn clock(s: &mut State, seed: &[u8; 32], effects: &mut Vec<Effect>) {
    let p = s.params.forward;
    if !p.on() {
        return;
    }
    // The first contract's clock begins when the network does (`open_ms`): until then no day
    // closes and the bank does not trade, and at that block the contract's life begins.
    if s.time_ms < p.open_ms {
        return;
    }
    if !s.forward.started {
        let today = s.forward_day_at(s.time_ms);
        let f = &mut s.forward;
        f.started = true;
        if f.open && f.sets == f.pool_buy && f.day_units == 0 {
            f.opened_day = today;
            f.day = today;
        }
    }
    let today = s.forward_day_at(s.time_ms);
    if today > s.forward.day {
        attempt(s, effects, 1, |s, fx| {
            let passed = today - s.forward.day;
            if s.forward.open {
                close_days(s, passed, today, fx)
            } else {
                s.forward.day = today;
                // A listing that could not be made is tried again each day of a staged launch.
                if p.life_days > 0 && !s.ending.done && s.forward.vault_status.is_active() {
                    let price = if s.forward.last_price > 0 {
                        s.forward.last_price
                    } else {
                        p.open_price
                    };
                    list(s, price, fx)?;
                }
                Ok(())
            }
        });
        harvest(s, effects);
    }
    if s.forward.step_due && s.forward_live() {
        attempt(s, effects, 2, |s, fx| {
            let left = s.forward_days_left();
            let near = in_band(s.forward_price(), s.forward_reference(), p.depth_band_bps);
            if left > u64::from(p.window_days) && near {
                step_floor(s, fx)?;
            }
            Ok(())
        });
        harvest(s, effects);
    }
    if s.forward.depth_due > 0 && s.forward_live() {
        attempt(s, effects, 3, deepen_slice);
    }
    // The bank: at the head of the block after each multiple of its period's height, here,
    // before any of the block's transactions. The block is fixed by its height, which no leader
    // sets; nothing lands the trade and nothing can leave it out or put itself in front of it.
    // A block with no draw does not trade.
    let every = p.bank_blocks.max(1);
    if s.height % every == 1 % every && seed.iter().any(|byte| *byte != 0) {
        let height = s.height;
        attempt(s, effects, 4, |s, fx| {
            if bank_trade(s, seed, fx)? {
                s.forward.bank.traded = height;
            }
            Ok(())
        });
        harvest(s, effects);
    }
}

/// One block's slice of the depth the schedule still asks for (decision 125). The maker adds
/// to its pool at the pool's own ratio, which is the price the pool shows: so it adds only
/// while that price is near the last closed day's, which no block can set, and only a
/// hundredth of what was asked at a time. Whoever pushes the price to have the maker add depth
/// there pushes it out of the band, and the maker waits.
fn deepen_slice(s: &mut State, effects: &mut Vec<Effect>) -> Res<()> {
    if !s.forward.vault_status.is_active() || s.forward.queue_debt > 0 {
        return Ok(());
    }
    let p = s.params.forward;
    if !in_band(s.forward_price(), s.forward_reference(), p.depth_band_bps) {
        return Ok(());
    }
    let f = &s.forward;
    let slice = f.depth_slice.max(f.set).min(f.depth_due);
    let showing = s.forward_price();
    let put = deepen(s, slice, showing)?;
    let f = &mut s.forward;
    if put == 0 {
        // The maker has no room or no MINE for it: the schedule's last line binds.
        f.depth_due = 0;
        return Ok(());
    }
    f.depth_due = f.depth_due.saturating_sub(put.max(slice));
    effects.push(Effect::FwdDeepened { mine: put });
    Ok(())
}

/// Asks for `more` MINE of depth, to be added over `depth_blocks` blocks.
fn ask_depth(s: &mut State, more: Amount) {
    let blocks = Amount::from(s.params.forward.depth_blocks.max(1));
    let f = &mut s.forward;
    f.depth_due = f.depth_due.saturating_add(more);
    f.depth_slice = f.depth_due.div_ceil(blocks);
}

/// Closes the forward's days up to `today`. The first of them takes the day's traded price, or
/// the pool's if nothing traded; the rest had no block and take the pool's price as the last
/// block left it (GDD 9.5: "A day with no trade takes the pool's price at the day's last
/// block"). Only the last `window_days` are kept, so a long gap closes no more than that many.
fn close_days(s: &mut State, passed: u64, today: u64, effects: &mut Vec<Effect>) -> Res<()> {
    let p = s.params.forward;
    let window = p.window_days as usize;
    let showing = s.forward_price();
    let was = s.forward.day;
    if s.ndf_guard.use_spot_vwap {
        let eligible_units = core::mem::take(&mut s.ndf_guard.day_eligible_units);
        let eligible_mine = core::mem::take(&mut s.ndf_guard.day_eligible_mine);
        s.ndf_guard.day_excluded_mine = 0;
        let floor_vol = s.ndf_guard.daily_volume_floor_mine;
        let trail_window = s.ndf_guard.trailing_window_days.max(1) as usize;
        s.ndf_guard.trailing_daily_volumes.push(eligible_mine);
        for _ in 0..(passed - 1).min(trail_window as u64) {
            s.ndf_guard.trailing_daily_volumes.push(0);
        }
        if s.ndf_guard.trailing_daily_volumes.len() > trail_window {
            let extra = s.ndf_guard.trailing_daily_volumes.len() - trail_window;
            s.ndf_guard.trailing_daily_volumes.drain(..extra);
        }
        s.forward.day_units = 0;
        s.forward.day_mine = 0;
        let twap_sum_hi = core::mem::take(&mut s.forward.day_twap_sum_hi);
        let twap_sum = core::mem::take(&mut s.forward.day_twap_sum);
        let twap_weight = core::mem::take(&mut s.forward.day_twap_weight);
        let _twap_count = core::mem::take(&mut s.forward.day_twap_count);
        s.forward.day = today;
        let raw_eligible_price = if eligible_mine >= floor_vol {
            if p.daily_clamp_bps > 0 && twap_weight > 0 {
                let vwap = crate::num::div_wide(twap_sum_hi, twap_sum, twap_weight)
                    .unwrap_or(PRICE_MOST)
                    .min(PRICE_MOST);
                Some(vwap.max(s.forward.floor))
            } else {
                day_price(eligible_units, eligible_mine).map(|px| px.max(s.forward.floor))
            }
        } else {
            None
        };
        let eligible_price = raw_eligible_price.map(|raw| {
            if p.daily_clamp_bps > 0 {
                let prev = s
                    .forward
                    .prices
                    .last()
                    .copied()
                    .unwrap_or(s.forward.listed);
                let delta = part(prev, u32::from(p.daily_clamp_bps));
                raw.clamp(prev.saturating_sub(delta), add(prev, delta))
                    .max(s.forward.floor)
            } else {
                raw
            }
        });
        if let Some(vwap) = eligible_price {
            s.forward.prices.push(vwap);
            if s.forward.prices.len() > window {
                let extra = s.forward.prices.len() - window;
                s.forward.prices.drain(..extra);
            }
            effects.push(Effect::FwdDay {
                day: was,
                price: vwap,
            });
        } else {
            s.ndf_guard.dropped_days = s.ndf_guard.dropped_days.saturating_add(1);
            effects.push(Effect::FwdDayDropped {
                day: was,
                eligible_volume: eligible_mine,
                floor: floor_vol,
            });
        }
        if passed > 1 && floor_vol > 0 {
            let skipped = (passed - 1).min(trail_window as u64);
            s.ndf_guard.dropped_days = s.ndf_guard.dropped_days.saturating_add(skipped);
        }
        // Under spot VWAP mode, expiry extends if zero eligible days have cleared yet.
        if p.life_days > 0
            && today >= s.forward.opened_day + p.life_days
            && !s.forward.prices.is_empty()
        {
            settle(s, effects)?;
            let price = s.forward.last_price;
            if !s.ending.done && s.forward.vault_status.is_active() {
                list(s, price, effects)?;
            }
            return Ok(());
        }
    } else {
        let f = &mut s.forward;
        let twap_sum_hi = core::mem::take(&mut f.day_twap_sum_hi);
        let twap_sum = core::mem::take(&mut f.day_twap_sum);
        let twap_weight = core::mem::take(&mut f.day_twap_weight);
        let _twap_count = core::mem::take(&mut f.day_twap_count);
        let raw_first = if p.daily_clamp_bps > 0 && twap_weight > 0 {
            crate::num::div_wide(twap_sum_hi, twap_sum, twap_weight)
                .unwrap_or(PRICE_MOST)
                .min(PRICE_MOST)
                .max(f.floor)
        } else {
            day_price(f.day_units, f.day_mine)
                .unwrap_or(showing)
                .max(f.floor)
        };
        let first = if p.daily_clamp_bps > 0 {
            let prev = f.prices.last().copied().unwrap_or(f.listed);
            let delta = part(prev, u32::from(p.daily_clamp_bps));
            raw_first
                .clamp(prev.saturating_sub(delta), add(prev, delta))
                .max(f.floor)
        } else {
            raw_first
        };
        f.day_units = 0;
        f.day_mine = 0;
        f.prices.push(first);
        for _ in 0..(passed - 1).min(window as u64) {
            f.prices.push(showing);
        }
        if f.prices.len() > window {
            let extra = f.prices.len() - window;
            f.prices.drain(..extra);
        }
        f.day = today;
        effects.push(Effect::FwdDay {
            day: was,
            price: first,
        });
        // Expiry, in a staged launch: the contract settles and the next opens at its price.
        if p.life_days > 0 && today >= s.forward.opened_day + p.life_days {
            settle(s, effects)?;
            let price = s.forward.last_price;
            if !s.ending.done && s.forward.vault_status.is_active() {
                list(s, price, effects)?;
            }
            return Ok(());
        }
    }
    let left = s.forward_days_left();
    let in_window = left <= u64::from(p.window_days);
    // The floor's step (decisions 109 and 124): the mean of a full window of daily prices must
    // have stood at so many floors at every one of a window's daily closes, one after another,
    // and never in the contract's last days. Then the step is due, and is carried out in the
    // first block where the pool shows a price near the last day's (`clock`).
    let f = &mut s.forward;
    let over = f.prices.len() == window
        && mean(&f.prices, f.floor, showing) >= f.floor.saturating_mul(p.step_floors as Amount);
    f.step_days = if over && !in_window {
        f.step_days.saturating_add(1)
    } else {
        0
    };
    f.step_due = f.step_days >= p.window_days;
    // The depth: asked for every so many days, and as much again when the last days begin. It
    // is added slice by slice (`deepen_slice`), never whole in a block.
    let since = |day: u64| day.saturating_sub(s.forward.opened_day) / u64::from(p.depth_days);
    let mut more = 0;
    if since(today) > since(was) {
        more =
            depth_target(s).saturating_sub(s.forward.pool_in.saturating_add(s.forward.depth_due));
    }
    if in_window && !s.forward.doubled {
        s.forward.doubled = true;
        more = cadd(
            more,
            cadd(s.forward.pool_in, cadd(s.forward.depth_due, more)?)?,
        )?;
    }
    if more > 0 {
        ask_depth(s, more);
    }
    Ok(())
}

/// Incubation ends (the Big Bang, or the backstop): the open contract settles on its last daily
/// prices, no other is listed, and what the maker, the bank and the rewards still hold joins the
/// protocol's liquidity (GDD 9.5, 9.10). Positions are paid when their accounts next touch the
/// forward, as after any settlement.
pub(crate) fn end(s: &mut State, effects: &mut Vec<Effect>) {
    if s.forward.contract == 0 {
        return;
    }
    let done = guarded(s, None, effects, |s, fx| {
        settle(s, fx)?;
        Ok(())
    });
    if done.is_err() {
        effects.push(Effect::FwdFaulted { part: 5 });
        return;
    }
    // Income waterfall (property 5 & 6): any unpaid NDF claims in the FIFO queue are paid from
    // the NDF house's own backing (maker first, then bank) BEFORE any surplus sweeps to Liquidity.
    // Unpaid claims that exceed NDF backing are NEVER erased.
    harvest(s, effects);
    if s.forward.queue_debt > 0 && s.forward.bank.mine > 0 {
        let take = s.forward.bank.mine.min(s.forward.queue_debt);
        s.forward.bank.mine -= take;
        s.forward.maker = add(s.forward.maker, take);
        s.forward.vault_income = add(s.forward.vault_income, take);
        harvest(s, effects);
    }
    let m = s.forward.maker;
    if m > 0 {
        s.forward.maker = 0;
        s.forward.vault_distributed = add(s.forward.vault_distributed, m);
        s.rule_add(RuleAccount::Liquidity, m);
    }
    let b = s.forward.bank.mine;
    if b > 0 {
        s.forward.bank.mine = 0;
        s.rule_add(RuleAccount::Liquidity, b);
    }
    let r = s.rewards;
    if r > 0 {
        s.rewards = 0;
        s.rule_add(RuleAccount::Liquidity, r);
    }
}

/// D-307: NDF is a pure passive AMM with zero house exposure or house backing.
/// House-backed obligations live exclusively on PERP (`perp.rs` / `PERP_BUSINESS_ID`).
/// Permanently refused with `Refusal::FwdShut`.
pub(crate) fn house_open(
    _s: &mut State,
    _who: AccountId,
    _id: u64,
    _side: Side,
    _margin: Amount,
    _max_profit: Amount,
) -> Result<(), Refusal> {
    Err(Refusal::FwdShut)
}

/// D-307: NDF has no house-backed obligations (PERP is the sole trading house).
/// Permanently refused with `Refusal::FwdShut`.
pub(crate) fn house_settle(
    _s: &mut State,
    _id: u64,
    _returned: Amount,
    _effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    Err(Refusal::FwdShut)
}

/// Counter-trend rebalancing trade executed by the rule-bound MM guard (`mm_guard.rs`) against
/// the passive NDF AMM using MINE from `RuleAccount::MarketMaker`. Any opposing Buy/Sell shares
/// held by the guard are paired back into `RuleAccount::MarketMaker` immediately.
/// Returns `(mine_spent_including_fee, shares_acquired)`.
pub(crate) fn mm_trade(
    s: &mut State,
    side: Side,
    offer: Amount,
    effects: &mut Vec<Effect>,
) -> Result<(Amount, Amount), Refusal> {
    if !s.forward_live() || !s.forward.vault_status.is_active() {
        return Err(Refusal::MmGuardBound);
    }
    let available = s.rule_balance(RuleAccount::MarketMaker);
    if offer == 0 || offer > available {
        return Err(Refusal::MmGuardBound);
    }
    let mut out = (0 as Amount, 0 as Amount);
    guarded(s, None, effects, |s, fx| {
        let f = &s.forward;
        let opening = open(
            f.pool_buy,
            f.pool_sell,
            f.set,
            side,
            offer,
            s.params.swap_fee_bps,
        )
        .ok_or(Refusal::MmGuardBound)?;
        let spent = cadd(opening.cost, opening.fee)?;
        if spent > s.rule_balance(RuleAccount::MarketMaker) {
            return Err(Refusal::MmGuardBound);
        }
        s.rule_sub(RuleAccount::MarketMaker, spent);
        let f = &mut s.forward;
        f.pot = cadd(f.pot, opening.cost)?;
        f.sets = cadd(f.sets, opening.sets)?;
        f.pool_buy = opening.pool_buy;
        f.pool_sell = opening.pool_sell;
        book_fee(s, opening.fee, fx)?;
        match side {
            Side::Buy => s.mm_guard.ndf_buy = cadd(s.mm_guard.ndf_buy, opening.shares)?,
            Side::Sell => s.mm_guard.ndf_sell = cadd(s.mm_guard.ndf_sell, opening.shares)?,
        }
        let pairs = s.mm_guard.ndf_buy.min(s.mm_guard.ndf_sell);
        if pairs > 0 {
            let back = cmul(pairs, s.forward.set)?;
            s.mm_guard.ndf_buy -= pairs;
            s.mm_guard.ndf_sell -= pairs;
            s.forward.sets = csub(s.forward.sets, pairs)?;
            s.forward.pot = csub(s.forward.pot, back)?;
            s.rule_add(RuleAccount::MarketMaker, back);
        }
        if !s.quoting_vault.enabled && !s.ndf_guard.use_spot_vwap {
            count(s, side, opening.shares, opening.cost);
        }
        out = (spent, opening.shares);
        Ok(())
    })?;
    Ok(out)
}

/// Voluntary external top-up to the NDF house vault (`TxBody::FwdFund`). Works in `Active`,
/// `WindingDown`, and `Retired` states so unpaid FIFO claims can always be paid even after
/// retirement.
pub(crate) fn fund(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.params.forward.on() {
        return Err(Refusal::FwdShut);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    s.debit(who, amount)?;
    let mut v = as_vault(&s.forward);
    let mut payouts = Vec::new();
    v.fund(amount, &mut s.fwd_queue, |entry, account, paid| {
        payouts.push((entry, account, paid));
    });
    sync_vault(&mut s.forward, v);
    effects.push(Effect::FwdFunded {
        account: who,
        amount,
    });
    for (entry, account, paid) in payouts {
        s.credit_winnings(account, paid);
        effects.push(Effect::FwdQueuePaid {
            entry,
            account,
            amount: paid,
        });
    }
    Ok(())
}

/// Begins irreversible wind-down of the NDF house vault (`Active -> WindingDown`). Stops new
/// trades, new obligations, bank trades, deepening, and new contract listings while letting all
/// existing positions settle and draining queued claims FIFO.
pub(crate) fn wind_down(s: &mut State, effects: &mut Vec<Effect>) -> Result<(), Refusal> {
    if !s.params.forward.on() {
        return Err(Refusal::FwdShut);
    }
    let mut v = as_vault(&s.forward);
    v.wind_down(Refusal::FwdShut)?;
    sync_vault(&mut s.forward, v);
    effects.push(Effect::FwdWindDown);
    Ok(())
}

/// Retires the NDF house vault (`WindingDown -> Retired`) once no contract or obligation remains
/// open. Allowed with unpaid FIFO claims: claims are preserved forever and paid strictly FIFO if
/// any funding arrives later.
pub(crate) fn retire(s: &mut State, effects: &mut Vec<Effect>) -> Result<(), Refusal> {
    if !s.params.forward.on() {
        return Err(Refusal::FwdShut);
    }
    let no_open = !s.forward.open && s.fwd_obligations.is_empty();
    let mut v = as_vault(&s.forward);
    v.retire(no_open, Refusal::FwdShut)?;
    sync_vault(&mut s.forward, v);
    effects.push(Effect::FwdRetired);
    Ok(())
}
