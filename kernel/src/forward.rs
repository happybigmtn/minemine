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
//! the maker when a settled contract's last position is paid. The fee rounds down.
//!
//! The first half of this file is arithmetic over plain numbers, public so that a client can
//! quote with the kernel's own rule and so that each can be proven on its own. The second half
//! is the bookkeeping.

use crate::effect::{Effect, Refusal};
use crate::num::{add, checked_mul_div, cmp_products, mul_div, part, sub, Amount};
use crate::state::{Position, Settled, State};
use crate::types::{AccountId, RuleAccount, Side};
use core::cmp::Ordering;

/// What one unit of notional's set holds, times the floor: 10^21.
pub const SCALE: Amount = 1_000_000_000_000_000_000_000;

/// The highest floor a contract may have: 1,000 USDC a MINE. A set is then a million units of
/// MINE, so what a set loses to rounding is under a millionth of it.
pub const FLOOR_MOST: Amount = 1_000_000_000_000_000;

/// The highest price recorded. A pool whose Buy shares are nearly gone shows more; a day's price
/// and the mean are held to this so that thirty of them add up inside 128 bits.
pub const PRICE_MOST: Amount = 1_000_000_000_000_000_000_000_000_000_000_000;

/// `a * b`, stopping the kernel on overflow, as `num::add` does.
fn mul(a: Amount, b: Amount) -> Amount {
    match a.checked_mul(b) {
        Some(v) => v,
        None => panic!("kernel arithmetic: a product passed 2^128"),
    }
}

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
    /// The fee, to stakers: a part of what was offered, rounded down.
    pub fee: Amount,
    /// The sets minted.
    pub sets: Amount,
    /// The MINE that goes into the pot: `sets` whole sets. What the account pays is this and
    /// the fee; what is left of the offer, under one set, is not taken.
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
    let fee = part(offered, fee_bps);
    let sets = (offered - fee) / set;
    if sets == 0 {
        return None;
    }
    let cost = sets.checked_mul(set)?;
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
    /// The fee, to stakers: a part of `gross`, rounded down.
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
    let all = mul(shares, set);
    checked_mul_div(shares, SCALE, price.max(floor).max(1))
        .unwrap_or(Amount::MAX)
        .min(all)
}

/// What `shares` Buy shares are paid at expiry: their sets less what as many Sell shares take,
/// that rounded up, so this is rounded down. Never less than nothing.
pub fn buy_pay(shares: Amount, set: Amount, floor: Amount, price: Amount) -> Amount {
    let all = mul(shares, set);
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
pub fn mean(prices: &[Amount], floor: Amount, otherwise: Amount) -> Amount {
    if prices.is_empty() {
        return otherwise.max(floor);
    }
    let mut sum: Amount = 0;
    for price in prices {
        sum = add(sum, (*price).min(PRICE_MOST));
    }
    (sum / prices.len() as Amount).max(floor)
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

/// Makes the first contract at genesis: the maker's pool at the opening price, with the floor at
/// half. The rest of the first block's MINE is kept for the crossing in the market's reserve.
pub(crate) fn genesis(s: &mut State) {
    let p = s.params.forward;
    if !p.on() {
        return;
    }
    s.forward.maker = p.maker_mine;
    s.forward.bank.mine = p.bank_mine;
    s.rewards = p.reward_mine;
    let kept = s.params.pool_mine - p.maker_mine - p.bank_mine - p.reward_mine;
    s.rule_add(RuleAccount::MarketReserve, kept);
    let mut none = Vec::new();
    list(s, p.open_price, &mut none);
}

/// The depth the schedule gives now: a part of all MINE mined by work, inside its two bounds
/// (GDD 9.5, "Depth follows the supply").
fn depth_target(s: &State) -> Amount {
    let p = &s.params.forward;
    part(s.supply.mined, p.depth_bps).clamp(p.depth_least, p.depth_most)
}

/// The most MINE the maker may have in the pool after putting `more` in: two fifths of what it
/// holds, counting what is in the pool already.
fn maker_room(s: &State) -> Amount {
    let f = &s.forward;
    let holds = add(f.maker, f.pool_in);
    part(holds, s.params.forward.maker_most_bps).saturating_sub(f.pool_in)
}

/// The maker turns every Buy and Sell share it holds outside the pool as a pair back into MINE.
fn maker_pairs(s: &mut State) {
    let f = &mut s.forward;
    let pairs = f.kept_buy.min(f.kept_sell);
    if pairs == 0 {
        return;
    }
    let back = mul(pairs, f.set);
    f.kept_buy -= pairs;
    f.kept_sell -= pairs;
    f.sets = sub(f.sets, pairs);
    f.pot = sub(f.pot, back);
    f.maker = add(f.maker, back);
}

/// The maker puts `mine` more into sets and adds them to the pool at the price it shows (or, for
/// an empty pool, at `price`). The shares that do not fit the pool's ratio it keeps. Returns the
/// MINE put in.
fn deepen(s: &mut State, mine: Amount, price: Amount) -> Amount {
    let mine = mine.min(maker_room(s)).min(s.forward.maker);
    let f = &mut s.forward;
    if f.set == 0 {
        return 0;
    }
    let sets = mine / f.set;
    if sets == 0 {
        return 0;
    }
    let cost = mul(sets, f.set);
    // The ratio to add in: the pool's own, or for a new pool the one that shows `price`:
    // `buy / (buy + sell) = floor / price`.
    let (ratio_buy, ratio_sell) = if f.pool_buy > 0 && f.pool_sell > 0 {
        (f.pool_buy, f.pool_sell)
    } else {
        (f.floor, price.max(f.floor + 1) - f.floor)
    };
    let (more_buy, more_sell) = if ratio_buy <= ratio_sell {
        (mul_div(sets, ratio_buy, ratio_sell).max(1), sets)
    } else {
        (sets, mul_div(sets, ratio_sell, ratio_buy).max(1))
    };
    f.maker -= cost;
    f.pot = add(f.pot, cost);
    f.sets = add(f.sets, sets);
    f.pool_buy = add(f.pool_buy, more_buy);
    f.pool_sell = add(f.pool_sell, more_sell);
    f.kept_buy = add(f.kept_buy, sets - more_buy);
    f.kept_sell = add(f.kept_sell, sets - more_sell);
    f.pool_in = add(f.pool_in, cost);
    maker_pairs(s);
    cost
}

/// Lists a contract that opens at `price` with its floor at half, and makes the maker's pool
/// with the depth the schedule gives. If the maker cannot make a pool, no contract is listed.
fn list(s: &mut State, price: Amount, effects: &mut Vec<Effect>) {
    let floor = (price / 2).clamp(1, FLOOR_MOST);
    let day = s.forward_day_at(s.time_ms);
    let f = &mut s.forward;
    f.contract += 1;
    f.open = f.contract != 0;
    f.opened_day = day;
    f.day = day;
    f.floor = floor;
    f.set = set_of(floor);
    f.steps = 0;
    f.doubled = false;
    f.pool_in = 0;
    f.day_units = 0;
    f.day_mine = 0;
    f.prices.clear();
    let depth = depth_target(s);
    // Twice the floor: both sides of the pool are equal.
    let put = deepen(s, depth, floor * 2);
    effects.push(Effect::FwdListed {
        contract: s.forward.contract,
        floor,
        depth: put,
    });
}

/// Pays an account what the forward owes it: for the open contract, the MINE between the floors
/// for each Buy share it held through a step; for a contract that has settled, that and every
/// share's payout, and the position is gone. Returns what was paid.
pub(crate) fn collect(s: &mut State, who: AccountId) -> Amount {
    let Some(pos) = s.positions.get(&who).copied() else {
        return 0;
    };
    if pos.contract == s.forward.contract && s.forward.open {
        let f = &mut s.forward;
        let due = mul(pos.buy, sub(pos.set, f.set));
        if due == 0 {
            return 0;
        }
        f.owed = sub(f.owed, due);
        f.pot = sub(f.pot, due);
        let set = f.set;
        if let Some(pos) = s.positions.get_mut(&who) {
            pos.set = set;
        }
        s.credit(who, due);
        return due;
    }
    let Some(record) = s.settled.get(&pos.contract).copied() else {
        return 0;
    };
    let stepped = mul(pos.buy, sub(pos.set, record.set));
    let paid = add(
        stepped,
        add(
            buy_pay(pos.buy, record.set, record.floor, record.price),
            sell_pay(pos.sell, record.set, record.floor, record.price),
        ),
    );
    let left = Settled {
        buy: sub(record.buy, pos.buy),
        sell: sub(record.sell, pos.sell),
        owed: sub(record.owed, stepped),
        pot: sub(record.pot, paid),
        ..record
    };
    s.positions.remove(&who);
    if left.buy == 0 && left.sell == 0 {
        // The last position is paid: what rounding left goes to the maker.
        s.settled.remove(&pos.contract);
        maker_gets(s, left.pot);
    } else {
        s.settled.insert(pos.contract, left);
    }
    s.credit(who, paid);
    paid
}

/// MINE that returns to the maker: to its account, or once incubation has ended to the
/// protocol's liquidity, where the maker's account went.
fn maker_gets(s: &mut State, mine: Amount) {
    if s.ending.done {
        s.rule_add(RuleAccount::Liquidity, mine);
    } else {
        s.forward.maker = add(s.forward.maker, mine);
    }
}

/// Whether an account may trade the forward: a contract is open, and the account is not one of
/// the project's named keys (GDD 9.5, "Who may not trade it").
fn may_trade(s: &State, who: &AccountId) -> Result<(), Refusal> {
    if !s.forward_live() {
        return Err(Refusal::FwdShut);
    }
    if s.is_project_key(who) {
        return Err(Refusal::NotAllowed);
    }
    Ok(())
}

/// The account's position in the open contract, made empty if it has none.
fn position(s: &mut State, who: AccountId) -> &mut Position {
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
    match s.positions.get_mut(&who) {
        Some(pos) => pos,
        None => unreachable!("the position was just made"),
    }
}

/// Adds a trade to the day's two sums (GDD 9.5, "The fixing, as integers").
fn count(s: &mut State, side: Side, shares: Amount, mine: Amount) {
    let f = &mut s.forward;
    f.day_units = f.day_units.saturating_add(shares);
    let notional = match side {
        // A Sell share costs `1 / K`: the MINE paid for it.
        Side::Sell => mine,
        // A Buy share costs its set less `1 / K`.
        Side::Buy => mul(shares, f.set).saturating_sub(mine),
    };
    f.day_mine = f.day_mine.saturating_add(notional);
}

/// An account opens a position: it posts MINE, which mints whole sets, and takes shares of one
/// side. Nothing moves unless it receives at least `least` shares.
pub(crate) fn trade(
    s: &mut State,
    who: AccountId,
    side: Side,
    mine: Amount,
    least: Amount,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    may_trade(s, &who)?;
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
    let held = s.accounts.get(&who).map_or(0, |a| a.mine);
    if held < add(opening.cost, opening.fee) {
        return Err(Refusal::Insufficient);
    }
    // What the forward already owes the account is paid before its position changes.
    collect(s, who);
    s.debit(who, add(opening.cost, opening.fee))?;
    let f = &mut s.forward;
    f.pot = add(f.pot, opening.cost);
    f.sets = add(f.sets, opening.sets);
    f.pool_buy = opening.pool_buy;
    f.pool_sell = opening.pool_sell;
    s.revenue.mine_today = add(s.revenue.mine_today, opening.fee);
    count(s, side, opening.shares, opening.cost);
    let pos = position(s, who);
    match side {
        Side::Buy => pos.buy = add(pos.buy, opening.shares),
        Side::Sell => pos.sell = add(pos.sell, opening.shares),
    }
    // A Buy share and a Sell share held together are a set: its MINE comes back at once.
    let pairs = pos.buy.min(pos.sell);
    pos.buy -= pairs;
    pos.sell -= pairs;
    let empty = pos.buy == 0 && pos.sell == 0;
    if empty {
        s.positions.remove(&who);
    }
    let f = &mut s.forward;
    match side {
        Side::Buy => {
            f.held_buy = sub(add(f.held_buy, opening.shares), pairs);
            f.held_sell = sub(f.held_sell, pairs);
        }
        Side::Sell => {
            f.held_sell = sub(add(f.held_sell, opening.shares), pairs);
            f.held_buy = sub(f.held_buy, pairs);
        }
    }
    let back = mul(pairs, f.set);
    f.sets = sub(f.sets, pairs);
    f.pot = sub(f.pot, back);
    if back > 0 {
        s.credit(who, back);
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
) -> Result<(), Refusal> {
    may_trade(s, &who)?;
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
    if closing.sets == 0 || (closing.gross < s.params.forward.min_trade && shares < has) {
        return Err(Refusal::FwdTooSmall);
    }
    let out = closing.gross - closing.fee;
    if out < least {
        return Err(Refusal::FwdUnmet);
    }
    collect(s, who);
    let f = &mut s.forward;
    f.pot = sub(f.pot, closing.gross);
    f.sets = sub(f.sets, closing.sets);
    f.pool_buy = closing.pool_buy;
    f.pool_sell = closing.pool_sell;
    match side {
        Side::Buy => f.held_buy = sub(f.held_buy, shares),
        Side::Sell => f.held_sell = sub(f.held_sell, shares),
    }
    s.revenue.mine_today = add(s.revenue.mine_today, closing.fee);
    count(s, side, shares, closing.gross);
    let pos = position(s, who);
    match side {
        Side::Buy => pos.buy -= shares,
        Side::Sell => pos.sell -= shares,
    }
    if pos.buy == 0 && pos.sell == 0 {
        s.positions.remove(&who);
    }
    s.credit(who, out);
    effects.push(Effect::FwdTraded {
        account: Some(who),
        side,
        opened: false,
        mine: closing.gross,
        shares,
        fee: closing.fee,
    });
    Ok(())
}

/// An account takes what the forward owes it.
pub(crate) fn claim(
    s: &mut State,
    who: AccountId,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.positions.contains_key(&who) {
        return Err(Refusal::FwdNoPosition);
    }
    let paid = collect(s, who);
    if paid > 0 {
        effects.push(Effect::FwdPaid {
            account: who,
            mine: paid,
        });
    }
    Ok(())
}

/// What the bank's shares are worth in MINE at the pool's price, rounded down.
fn bank_worth(s: &State) -> Amount {
    let f = &s.forward;
    let all = add(f.pool_buy, f.pool_sell);
    if all == 0 {
        return 0;
    }
    add(
        mul_div(mul(f.bank.buy, f.set), f.pool_sell, all),
        mul_div(mul(f.bank.sell, f.set), f.pool_buy, all),
    )
}

/// The bank's one trade of a period (GDD 9.5, "The bank", lines 1 to 8), drawn from the block's
/// own draw (`BlockInputs::seed`). Byte 0 keeps or flips the mood; bytes 1 to 16 draw the
/// direction.
pub(crate) fn bank_trade(s: &mut State, value: &[u8; 32], effects: &mut Vec<Effect>) {
    if !s.forward_live() {
        return;
    }
    let p = s.params.forward;
    // Line 3: the mood persists with seven chances in eight.
    if value[0].is_multiple_of(s.params.bank_flip_one_in.max(1)) {
        s.forward.bank.busy = !s.forward.bank.busy;
    }
    let f = &s.forward;
    let busy = f.bank.busy;
    let net = bank_worth(s);
    let holds = add(f.bank.mine, net);
    if holds == 0 {
        return;
    }
    // Line 5: even with nothing held; the chance of buying the side it holds less of rises in a
    // straight line to nine in ten when its net position is a fifth of what it holds.
    let full = part(holds, p.bank_lean_at_bps).max(1);
    let lean = mul_div(net.min(full), p.bank_lean_bps as Amount, full);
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
    let half = part(add(f.pool_buy, f.pool_sell), move_bps) / 2;
    let sets = match side {
        Side::Buy => half,
        Side::Sell => mul_div(half, f.pool_buy, f.pool_sell.max(1)),
    };
    let wanted = sets.saturating_mul(f.set);
    // The fee is a part of what is offered, so the offer is the sets' MINE over what the fee
    // leaves, rounded up.
    let keeps = crate::num::BPS - (s.params.swap_fee_bps as Amount).min(crate::num::BPS - 1);
    let offer = ceil_mul_div(wanted, crate::num::BPS, keeps)
        .unwrap_or(Amount::MAX)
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
        return;
    };
    // Line 6: it pays the fee, and its trade is in the day's price like anyone's.
    let f = &mut s.forward;
    f.bank.mine = sub(f.bank.mine, add(opening.cost, opening.fee));
    f.pot = add(f.pot, opening.cost);
    f.sets = add(f.sets, opening.sets);
    f.pool_buy = opening.pool_buy;
    f.pool_sell = opening.pool_sell;
    match side {
        Side::Buy => f.bank.buy = add(f.bank.buy, opening.shares),
        Side::Sell => f.bank.sell = add(f.bank.sell, opening.shares),
    }
    // Line 7: a Buy share and a Sell share it holds together are a set, taken back at once.
    let pairs = f.bank.buy.min(f.bank.sell);
    let back = mul(pairs, f.set);
    f.bank.buy -= pairs;
    f.bank.sell -= pairs;
    f.sets = sub(f.sets, pairs);
    f.pot = sub(f.pot, back);
    f.bank.mine = add(f.bank.mine, back);
    s.revenue.mine_today = add(s.revenue.mine_today, opening.fee);
    count(s, side, opening.shares, opening.cost);
    effects.push(Effect::FwdTraded {
        account: None,
        side,
        opened: true,
        mine: opening.cost,
        shares: opening.shares,
        fee: opening.fee,
    });
}

/// The floor steps up (GDD 9.5, "The floor steps up"; decision 109): to half the least of the
/// mean, the last day's price and the price the pool shows. Each Buy share is paid the MINE
/// between the two floors, the maker's and the bank's at once and an account's when it is next
/// touched; the maker takes its pool back, turns its pairs into MINE and makes a new pool at the
/// price then showing.
fn step_floor(s: &mut State, mean: Amount, effects: &mut Vec<Effect>) {
    let showing = s.forward_price();
    let f = &s.forward;
    let last = f.prices.last().copied().unwrap_or(showing);
    let floor = (mean.min(last).min(showing) / 2).min(FLOOR_MOST);
    let set = set_of(floor);
    if floor <= f.floor || set >= f.set || set == 0 {
        return;
    }
    let between = f.set - set;
    let f = &mut s.forward;
    // The maker takes its pool back.
    f.kept_buy = add(f.kept_buy, f.pool_buy);
    f.kept_sell = add(f.kept_sell, f.pool_sell);
    f.pool_buy = 0;
    f.pool_sell = 0;
    f.pool_in = 0;
    // Every Buy share is paid the MINE between the floors, and its set shrinks to match.
    let to_maker = mul(f.kept_buy, between);
    let to_bank = mul(f.bank.buy, between);
    let to_accounts = mul(f.held_buy, between);
    f.maker = add(f.maker, to_maker);
    f.bank.mine = add(f.bank.mine, to_bank);
    f.owed = add(f.owed, to_accounts);
    f.pot = sub(f.pot, add(to_maker, to_bank));
    f.floor = floor;
    f.set = set;
    f.steps += 1;
    maker_pairs(s);
    let depth = depth_target(s);
    let put = deepen(s, depth, showing);
    effects.push(Effect::FwdStepped {
        floor,
        paid: add(add(to_maker, to_bank), to_accounts),
        depth: put,
    });
}

/// Settles the open contract (GDD 9.5, "Settlement"): fixes `S`, the plain mean of the last
/// daily prices, pays the maker's and the bank's shares at once, sets aside what the accounts'
/// shares can be paid at most, and returns the rest of the pot to the maker. Trading is closed.
/// Each account is paid when it next touches the forward (`collect`).
fn settle(s: &mut State, effects: &mut Vec<Effect>) {
    if !s.forward.open {
        return;
    }
    let showing = s.forward_price();
    let f = &mut s.forward;
    let price = mean(&f.prices, f.floor, showing).min(PRICE_MOST);
    // The maker takes its pool back; its shares and the bank's are paid like anyone's.
    f.kept_buy = add(f.kept_buy, f.pool_buy);
    f.kept_sell = add(f.kept_sell, f.pool_sell);
    f.pool_buy = 0;
    f.pool_sell = 0;
    f.pool_in = 0;
    let (set, floor) = (f.set, f.floor);
    let bank_paid = add(
        buy_pay(f.bank.buy, set, floor, price),
        sell_pay(f.bank.sell, set, floor, price),
    );
    // What the accounts' shares are paid at most: each account's payout rounds down, so the sum
    // of them is no more than the same rule on all their shares together.
    let reserved = add(
        f.owed,
        add(
            buy_pay(f.held_buy, set, floor, price),
            sell_pay(f.held_sell, set, floor, price),
        ),
    );
    let maker_paid = sub(f.pot, add(bank_paid, reserved));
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
    f.bank.mine = add(f.bank.mine, bank_paid);
    f.bank.buy = 0;
    f.bank.sell = 0;
    f.maker = add(f.maker, maker_paid);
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
    f.last_price = price;
    f.last_set = set;
    f.last_floor = floor;
    if record.buy == 0 && record.sell == 0 {
        // Nobody else held a share: nothing was set aside.
        f.maker = add(f.maker, record.pot);
    } else {
        s.settled.insert(contract, record);
    }
    effects.push(Effect::FwdSettled {
        contract,
        price,
        maker: maker_paid,
        bank: bank_paid,
        reserved,
    });
}

/// The forward's clock, at the head of a block: the days that closed since the last block, with
/// what a closed day can set off (expiry and the next listing, a step of the floor, the depth),
/// and the bank's trade for the period.
pub(crate) fn clock(s: &mut State, seed: &[u8; 32], effects: &mut Vec<Effect>) {
    if s.forward.contract == 0 {
        return;
    }
    let p = s.params.forward;
    let today = s.forward_day_at(s.time_ms);
    if today > s.forward.day {
        let passed = today - s.forward.day;
        if s.forward.open {
            close_days(s, passed, today, effects);
        } else {
            s.forward.day = today;
        }
    }
    // The bank: at the head of the block after each multiple of its period's height, here,
    // before any of the block's transactions. The block is fixed by its height, which no leader
    // sets; nothing lands the trade and nothing can leave it out or put itself in front of it.
    // A block with no draw does not trade.
    let every = p.bank_blocks.max(1);
    if s.height % every == 1 % every && seed.iter().any(|byte| *byte != 0) {
        s.forward.bank.traded = s.height;
        bank_trade(s, seed, effects);
    }
}

/// Closes the forward's days up to `today`. The first of them takes the day's traded price, or
/// the pool's if nothing traded; the rest had no block and take the pool's price as the last
/// block left it (GDD 9.5: "A day with no trade takes the pool's price at the day's last
/// block"). Only the last `window_days` are kept, so a long gap closes no more than that many.
fn close_days(s: &mut State, passed: u64, today: u64, effects: &mut Vec<Effect>) {
    let p = s.params.forward;
    let window = p.window_days as usize;
    let showing = s.forward_price();
    let was = s.forward.day;
    let f = &mut s.forward;
    let first = day_price(f.day_units, f.day_mine)
        .unwrap_or(showing)
        .max(f.floor);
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
        settle(s, effects);
        let price = s.forward.last_price;
        if !s.ending.done {
            list(s, price, effects);
        }
        return;
    }
    let left = s.forward_days_left();
    let in_window = left <= u64::from(p.window_days);
    // A step of the floor: when the mean of a full window of daily prices reaches so many
    // floors, and never in the contract's last days.
    let f = &s.forward;
    if !in_window && f.prices.len() == window {
        let mean = mean(&f.prices, f.floor, showing);
        if mean >= f.floor.saturating_mul(p.step_floors as Amount) {
            step_floor(s, mean, effects);
        }
    }
    // The depth: brought up to the schedule every so many days, and as much again when the last
    // days begin.
    let since = |day: u64| day.saturating_sub(s.forward.opened_day) / u64::from(p.depth_days);
    let mut more = 0;
    if since(today) > since(was) {
        more = depth_target(s).saturating_sub(s.forward.pool_in);
    }
    if in_window && !s.forward.doubled {
        s.forward.doubled = true;
        more = add(more, add(s.forward.pool_in, more));
    }
    if more > 0 && s.forward_live() {
        let showing = s.forward_price();
        let put = deepen(s, more, showing);
        if put > 0 {
            effects.push(Effect::FwdDeepened { mine: put });
        }
    }
}

/// Incubation ends (the Big Bang, or the backstop): the open contract settles on its last daily
/// prices, no other is listed, and what the maker, the bank and the rewards still hold joins the
/// protocol's liquidity (GDD 9.5, 9.10). Positions are paid when their accounts next touch the
/// forward, as after any settlement.
pub(crate) fn end(s: &mut State, effects: &mut Vec<Effect>) {
    if s.forward.contract == 0 {
        return;
    }
    settle(s, effects);
    let f = &mut s.forward;
    let left = add(add(f.maker, f.bank.mine), s.rewards);
    f.maker = 0;
    f.bank.mine = 0;
    s.rewards = 0;
    s.rule_add(RuleAccount::Liquidity, left);
}
