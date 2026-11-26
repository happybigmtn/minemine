//! Integer quotes for the genesis MEME curve. Virtual MINE provides price depth. Only MINE
//! actually paid into the reserve is available to sellers.

use crate::{
    num::{checked_mul_div, part, Amount, BPS},
    MINE,
};

/// Initial virtual MINE reserve.
pub const VIRTUAL_MINE: Amount = 10_000 * MINE;
/// Initial virtual MEME reserve, in 18-decimal units.
pub const VIRTUAL_MEME: Amount = 1_000_000 * MINE;
/// Permanent fee, in basis points of MINE (`1%`).
pub const BASE_FEE_BPS: u32 = 100;
/// Extra opening fee, in basis points of MINE at the launch height (legacy singleton curve).
pub const OPENING_SURCHARGE_BPS: u32 = 400;
/// Number of blocks over which the opening fee falls to zero (legacy singleton curve).
pub const DECAY_BLOCKS: u64 = 1_800;

/// Minimum opening bid for a canonical ticker English auction (`5 MINE`, D-435).
pub const AUCTION_MIN_OPENING_BID: Amount = 5 * MINE;
/// Deterministic English auction clock duration (`5` minutes = `300,000 ms`, D-435).
pub const AUCTION_DURATION_MS: u64 = 300_000;
/// Anti-snipe window at the end of an auction (`60s`, D-435).
pub const AUCTION_ANTI_SNIPE_WINDOW_MS: u64 = 60_000;
/// Anti-snipe deadline extension added when a bid lands inside the final `60s` (`+60s`, D-435).
pub const AUCTION_ANTI_SNIPE_EXTEND_MS: u64 = 60_000;
/// Minimum bid step over the current high bid in basis points (`+5%`, D-435).
pub const AUCTION_MIN_STEP_BPS: u32 = 500;
/// Minimum absolute bid step over the current high bid (`+1 MINE`, D-435).
pub const AUCTION_MIN_STEP_WEI: Amount = MINE;
/// Protocol fee routed to `BusinessId(6)` (`07 MEME`) upon auction finalization (`10%`, V4.2 R7;
/// remaining `90%` seeds the ticker's redeemable `meme_curve.rs` reserve).
pub const AUCTION_PROTOCOL_FEE_BPS: u32 = 1_000;
/// Share of trailing settled auction clearing price anchoring the dynamic opening floor (`50%`, V4 D-435).
pub const AUCTION_DYNAMIC_FLOOR_BPS: u32 = 5_000;
/// Maximum dynamic opening bid cap for canonical ticker auctions (`250 MINE`, V4.2 R7).
pub const AUCTION_MAX_OPENING_BID: Amount = 250 * MINE;
/// Lazy time-decay half-life for `meme_trailing_clearing_price` without a settled auction (`7 days`, V4.2 R7).
pub const AUCTION_FLOOR_DECAY_MS: u64 = 7 * 86_400_000;

/// Normalized canonical MEME ticker key (`2..=8` uppercase ASCII `[A-Z0-9]`, D-435).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TickerKey {
    /// Active length in bytes (`2..=8`).
    pub len: u8,
    /// Canonical uppercase ASCII bytes, zero-padded past `len`.
    pub bytes: [u8; 8],
}

impl TickerKey {
    /// Normalizes a raw ASCII ticker (`2..=8` `[A-Za-z0-9]`) into uppercase canonical form.
    ///
    /// # Errors
    /// Returns [`crate::Refusal::BadParam`] when length is outside `2..=8` or any byte is not
    /// ASCII alphanumeric.
    pub fn normalize(raw: &str) -> Result<Self, crate::Refusal> {
        let src = raw.as_bytes();
        if src.len() < 2 || src.len() > 8 {
            return Err(crate::Refusal::BadParam);
        }
        let mut bytes = [0u8; 8];
        for (dst, &b) in bytes.iter_mut().zip(src.iter()) {
            if !b.is_ascii_alphanumeric() {
                return Err(crate::Refusal::BadParam);
            }
            *dst = b.to_ascii_uppercase();
        }
        Ok(Self {
            len: src.len() as u8,
            bytes,
        })
    }

    /// Reconstructs a validated canonical [`TickerKey`] from encoded raw fields.
    pub fn from_raw(len: u8, bytes: [u8; 8]) -> Option<Self> {
        let key = Self { len, bytes };
        key.is_valid().then_some(key)
    }

    /// Whether this key holds a canonical `2..=8` uppercase `[A-Z0-9]` ticker with zero tail.
    pub fn is_valid(self) -> bool {
        let n = usize::from(self.len);
        if !(2..=8).contains(&n) {
            return false;
        }
        self.bytes[..n]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && self.bytes[n..].iter().all(|&b| b == 0)
    }

    /// Returns the active canonical ticker bytes.
    pub fn as_bytes(&self) -> &[u8] {
        let n = usize::from(self.len).min(self.bytes.len());
        &self.bytes[..n]
    }

    /// Returns the canonical ticker as UTF-8 `&str` (empty if malformed).
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

/// Active anti-snipe English auction for one canonical ticker (`State::meme_auctions`, D-435).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemeAuction {
    /// Account that opened the auction.
    pub opener: crate::AccountId,
    /// Current leading bidder whose ordinary `MINE` is escrowed in `high_bid`.
    pub high_bidder: crate::AccountId,
    /// Current leading bid in ordinary `MINE` wei (`>= AUCTION_MIN_OPENING_BID`).
    pub high_bid: Amount,
    /// Block timestamp (`ms`) when the auction opened.
    pub opened_ms: u64,
    /// Deterministic close timestamp (`ms`); extends `+60s` on bids inside the final `60s`.
    pub close_ms: u64,
    /// Number of accepted bids (`>= 1`).
    pub bid_count: u32,
}

/// Canonical graduated ticker bonding-curve market (`State::meme_tickers`, D-435).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickerMarket {
    /// Account that won the canonical ticker English auction.
    pub winner: crate::AccountId,
    /// Final winning auction bid in ordinary `MINE` wei.
    pub winning_bid: Amount,
    /// Block height at which the auction finalized and the curve opened.
    pub opens_at: u64,
    /// Real reserve and issued canonical ticker token supply.
    pub curve: Curve,
    /// Legacy fallback accumulator when `fee_router_enabled` is false.
    pub product_fees: Amount,
    /// Legacy fallback accumulator when `fee_router_enabled` is false.
    pub mine_fees: Amount,
    /// Latest settled batch trade on this ticker's curve, if any.
    pub last_trade: Option<Trade>,
}

/// One canonical ticker curve swap queued into the current block's uniform clearing batch
/// (`State::meme_ticker_batch`, D-435 / D-505).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickerOrder {
    /// Canonical ticker being traded.
    pub ticker: TickerKey,
    /// Trader account.
    pub account: crate::AccountId,
    /// `Side::Buy` (escrows gross MINE) or `Side::Sell` (escrows ticker tokens).
    pub side: crate::Side,
    /// Escrowed input amount.
    pub amount: Amount,
    /// Minimum net output accepted; unmet orders refund whole.
    pub min_out: Amount,
}

/// Applies lazy 7-day half-life decay to `trailing` from `last_settled_ms` to `now_ms` (V4.2 R7).
pub fn decayed_trailing_price(trailing: Amount, last_settled_ms: u64, now_ms: u64) -> Amount {
    if trailing == 0 || last_settled_ms == 0 || now_ms <= last_settled_ms {
        return trailing;
    }
    let halvings = (now_ms - last_settled_ms) / AUCTION_FLOOR_DECAY_MS;
    if halvings >= 128 {
        0
    } else {
        trailing >> halvings
    }
}

/// Computes the `Curve + Delta` dynamic minimum opening bid (V4.2 R7):
/// `max(AUCTION_MIN_OPENING_BID (5 MINE), min(50% of trailing, AUCTION_MAX_OPENING_BID (250 MINE)))`.
pub fn opening_min_bid(trailing_clearing_price: Amount) -> Amount {
    part(trailing_clearing_price, AUCTION_DYNAMIC_FLOOR_BPS)
        .clamp(AUCTION_MIN_OPENING_BID, AUCTION_MAX_OPENING_BID)
}

/// Computes the time-decayed dynamic minimum opening bid at `now_ms` (V4.2 R7).
pub fn opening_min_bid_at(trailing_clearing_price: Amount, last_settled_ms: u64, now_ms: u64) -> Amount {
    opening_min_bid(decayed_trailing_price(
        trailing_clearing_price,
        last_settled_ms,
        now_ms,
    ))
}

/// Updates the exponentially smoothed trailing settled auction clearing price (`3/4 * prev + 1/4 * bid`)
/// in exact 256-bit arithmetic (`0` overflow at `1e25+` wei), seeding from `AUCTION_MIN_OPENING_BID`
/// (`5 MINE`) when `prev == 0` instead of adopting the first bid outright (V4.2 R7).
pub fn next_trailing_clearing_price(prev: Amount, settled_bid: Amount) -> Amount {
    let base = if prev == 0 {
        AUCTION_MIN_OPENING_BID
    } else {
        prev
    };
    let num = crate::num::add_wide(crate::num::mul_wide(base, 3), (0, settled_bid));
    crate::num::div_rem_wide(num.0, num.1, 4).map_or(settled_bid, |(q, _)| q)
}

/// Computes the minimum valid next bid (`>= +5%` ceil, floored at `+1 MINE`) over `current_high`.
pub fn min_next_bid(current_high: Amount) -> Option<Amount> {
    let pct_step = fee_of_bps(current_high, AUCTION_MIN_STEP_BPS)?;
    let step = pct_step.max(AUCTION_MIN_STEP_WEI);
    current_high.checked_add(step)
}

/// Upward-rounded `bps` basis points of `amount` so dust splitting cannot avoid fees.
pub fn fee_of_bps(amount: Amount, bps: u32) -> Option<Amount> {
    let fee = part(amount, bps);
    let fractional = !((amount % BPS) * u128::from(bps)).is_multiple_of(BPS);
    fee.checked_add(u128::from(fractional))
}

/// Reserves needed to quote a MEME trade. The supply is the outstanding curve inventory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Curve {
    /// Real MINE retained for sellers, after fees.
    pub mine_reserve: Amount,
    /// MEME issued to traders and still outstanding, in 18-decimal units.
    pub meme_supply: Amount,
}

/// A trade's amounts, with the full fee taken from its MINE leg.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    /// The resulting curve after the trade.
    pub after: Curve,
    /// MINE paid by the buyer or received by the seller.
    pub mine: Amount,
    /// MEME minted for the buyer or returned by the seller.
    pub meme: Amount,
    /// MINE reserved for staked MEME book ownership.
    pub product_fee: Amount,
    /// MINE reserved for staked MINE.
    pub mine_fee: Amount,
}

/// Fee in basis points at a given height. Quotes are unavailable before the opening height.
pub fn fee_bps(opens_at: u64, height: u64) -> Option<u32> {
    let age = height.checked_sub(opens_at)?;
    let remaining = DECAY_BLOCKS.saturating_sub(age);
    let surcharge = u64::from(OPENING_SURCHARGE_BPS) * remaining / DECAY_BLOCKS;
    Some(BASE_FEE_BPS + surcharge as u32)
}

fn fee_of(amount: Amount, opens_at: u64, height: u64) -> Option<Amount> {
    let bps = fee_bps(opens_at, height)?;
    // Use upward rounding so splitting the MINE leg into dust cannot avoid fees.
    let fee = part(amount, bps);
    let fractional = !((amount % BPS) * u128::from(bps)).is_multiple_of(BPS);
    fee.checked_add(u128::from(fractional))
}

fn split_fee(fee: Amount) -> (Amount, Amount) {
    crate::fee_split::split_staker_fees(fee)
}

impl Curve {
    /// Atomically seeds a newly graduated canonical ticker curve with `into_reserve` MINE (`80%`
    /// of the winning English auction bid, zero extra fee) and returns `(after_curve, minted)`.
    pub fn seed_opening(self, into_reserve: Amount) -> Option<(Self, Amount)> {
        if into_reserve == 0 {
            return None;
        }
        let virtual_mine = VIRTUAL_MINE.checked_add(self.mine_reserve)?;
        let virtual_meme = VIRTUAL_MEME.checked_sub(self.meme_supply)?;
        let meme = checked_mul_div(
            virtual_meme,
            into_reserve,
            virtual_mine.checked_add(into_reserve)?,
        )?;
        if meme == 0 {
            return None;
        }
        let after = Self {
            mine_reserve: self.mine_reserve.checked_add(into_reserve)?,
            meme_supply: self.meme_supply.checked_add(meme)?,
        };
        if after.meme_supply >= VIRTUAL_MEME {
            return None;
        }
        Some((after, meme))
    }

    /// Buy canonical ticker tokens with gross MINE at a fixed `fee_bps` rate (e.g. `100 bps` = 1%).
    pub fn buy_flat(self, mine: Amount, fee_bps: u32) -> Option<Quote> {
        let fee = fee_of_bps(mine, fee_bps)?;
        let into_reserve = mine.checked_sub(fee)?;
        let virtual_mine = VIRTUAL_MINE.checked_add(self.mine_reserve)?;
        let virtual_meme = VIRTUAL_MEME.checked_sub(self.meme_supply)?;
        let meme = checked_mul_div(
            virtual_meme,
            into_reserve,
            virtual_mine.checked_add(into_reserve)?,
        )?;
        if meme == 0 {
            return None;
        }
        let after_supply = self.meme_supply.checked_add(meme)?;
        if after_supply >= VIRTUAL_MEME {
            return None;
        }
        let (product_fee, mine_fee) = split_fee(fee);
        Some(Quote {
            after: Curve {
                mine_reserve: self.mine_reserve.checked_add(into_reserve)?,
                meme_supply: after_supply,
            },
            mine,
            meme,
            product_fee,
            mine_fee,
        })
    }

    /// Sell outstanding canonical ticker tokens for MINE at a fixed `fee_bps` rate (`100 bps`).
    pub fn sell_flat(self, meme: Amount, fee_bps: u32) -> Option<Quote> {
        let supply_after = self.meme_supply.checked_sub(meme)?;
        let virtual_mine = VIRTUAL_MINE.checked_add(self.mine_reserve)?;
        let virtual_meme = VIRTUAL_MEME.checked_sub(self.meme_supply)?;
        if virtual_meme == 0 {
            return None;
        }
        let gross = checked_mul_div(virtual_mine, meme, virtual_meme.checked_add(meme)?)?;
        let mine_reserve = self.mine_reserve.checked_sub(gross)?;
        let fee = fee_of_bps(gross, fee_bps)?;
        let mine = gross.checked_sub(fee)?;
        if mine == 0 {
            return None;
        }
        let (product_fee, mine_fee) = split_fee(fee);
        Some(Quote {
            after: Curve {
                mine_reserve,
                meme_supply: supply_after,
            },
            mine,
            meme,
            product_fee,
            mine_fee,
        })
    }

    /// Buy MEME with a gross MINE amount. A zero or unfillable order has no quote.
    pub fn buy(self, mine: Amount, opens_at: u64, height: u64) -> Option<Quote> {
        let fee = fee_of(mine, opens_at, height)?;
        let into_reserve = mine.checked_sub(fee)?;
        let virtual_mine = VIRTUAL_MINE.checked_add(self.mine_reserve)?;
        let virtual_meme = VIRTUAL_MEME.checked_sub(self.meme_supply)?;
        let meme = checked_mul_div(
            virtual_meme,
            into_reserve,
            virtual_mine.checked_add(into_reserve)?,
        )?;
        if meme == 0 {
            return None;
        }
        let (product_fee, mine_fee) = split_fee(fee);
        Some(Quote {
            after: Curve {
                mine_reserve: self.mine_reserve.checked_add(into_reserve)?,
                meme_supply: self.meme_supply.checked_add(meme)?,
            },
            mine,
            meme,
            product_fee,
            mine_fee,
        })
    }

    /// Sell outstanding MEME for MINE. Virtual MINE can never fund a payout.
    pub fn sell(self, meme: Amount, opens_at: u64, height: u64) -> Option<Quote> {
        let supply_after = self.meme_supply.checked_sub(meme)?;
        let virtual_mine = VIRTUAL_MINE.checked_add(self.mine_reserve)?;
        let virtual_meme = VIRTUAL_MEME.checked_sub(self.meme_supply)?;
        if virtual_meme == 0 {
            return None;
        }
        let gross = checked_mul_div(virtual_mine, meme, virtual_meme.checked_add(meme)?)?;
        let mine_reserve = self.mine_reserve.checked_sub(gross)?;
        let fee = fee_of(gross, opens_at, height)?;
        let mine = gross.checked_sub(fee)?;
        if mine == 0 {
            return None;
        }
        let (product_fee, mine_fee) = split_fee(fee);
        Some(Quote {
            after: Curve {
                mine_reserve,
                meme_supply: supply_after,
            },
            mine,
            meme,
            product_fee,
            mine_fee,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::cmp_products;

    #[test]
    fn launch_is_unfunded_and_a_round_trip_cannot_profit() {
        let launch = Curve::default();
        assert_eq!(launch.sell(MINE, 1, 1), None);
        let buy = launch.buy(100 * MINE, 1, 1).unwrap();
        assert_eq!(buy.product_fee, buy.mine_fee);
        assert_eq!(
            buy.after.mine_reserve + buy.product_fee + buy.mine_fee,
            buy.mine
        );
        assert!(cmp_products(
            VIRTUAL_MINE + buy.after.mine_reserve,
            VIRTUAL_MEME - buy.after.meme_supply,
            VIRTUAL_MINE,
            VIRTUAL_MEME,
        )
        .is_ge());

        let sell = buy.after.sell(buy.meme, 1, 2).unwrap();
        assert_eq!(sell.after.meme_supply, 0);
        assert_eq!(
            sell.after.mine_reserve + sell.mine + sell.product_fee + sell.mine_fee,
            buy.after.mine_reserve
        );
        assert!(sell.mine < buy.mine);
    }

    #[test]
    fn opening_fee_falls_to_the_permanent_fee() {
        assert_eq!(fee_bps(10, 9), None);
        assert_eq!(fee_bps(10, 10), Some(500));
        assert_eq!(fee_bps(10, 910), Some(300));
        assert_eq!(fee_bps(10, 1810), Some(100));
        assert_eq!(fee_bps(10, u64::MAX), Some(100));
    }
}

/// Genesis MEME market. Real seller funds and the two staking shares are separate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Market {
    /// First height at which trades are accepted.
    pub opens_at: u64,
    /// Real reserve and issued token supply.
    pub curve: Curve,
    /// MINE earmarked for staked MEME book ownership.
    pub product_fees: Amount,
    /// MINE earmarked for staked MINE.
    pub mine_fees: Amount,
    /// The latest settled trade, once one exists.
    pub last_trade: Option<Trade>,
}

/// The amounts of the newest settled MEME trade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trade {
    /// The side of the trade from the player's perspective.
    pub side: crate::Side,
    /// Block where the trade settled.
    pub height: u64,
    /// Gross MINE from a buy or net MINE from a sale.
    pub mine: Amount,
    /// MEME bought or sold.
    pub meme: Amount,
}

/// One MEME curve swap queued into the current block's uniform clearing batch (`State::meme_batch`, D-505).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemeOrder {
    /// Trader account.
    pub account: crate::AccountId,
    /// `Side::Buy` (escrows gross MINE) or `Side::Sell` (escrows MEME).
    pub side: crate::Side,
    /// Escrowed input amount.
    pub amount: Amount,
    /// Minimum net output accepted; unmet orders refund whole.
    pub min_out: Amount,
}

pub(crate) fn valid(s: &crate::State) -> bool {
    use std::collections::BTreeMap;

    if !s.meme_batch.is_empty() || !s.meme_ticker_batch.is_empty() {
        return false;
    }
    let meme_in_biz = s
        .biz_pools
        .contains_key(&crate::types::business_ids::MEME);
    let ve_locked = if meme_in_biz {
        0
    } else {
        s.ve_pools
            .get(&crate::types::StakeToken::Meme)
            .map_or(0, |p| p.total_locked)
    };
    let legacy_ok = match s.meme_markets.get(&()) {
        None => s.meme_holders.is_empty() && ve_locked == 0,
        Some(market) => {
            let holders_sum = s.meme_holders.values().try_fold(0u128, |sum, &held| {
                if held < MINE {
                    return None;
                }
                sum.checked_add(held)
            });
            let total = holders_sum.and_then(|h| h.checked_add(ve_locked));
            total == Some(market.curve.meme_supply) && market.curve.meme_supply < VIRTUAL_MEME
        }
    };
    if !legacy_ok {
        return false;
    }

    // Canonical ticker auctions (D-435): valid keys, disjoint from graduated tickers, >= min bid.
    for (ticker, auction) in &s.meme_auctions {
        if !ticker.is_valid()
            || s.meme_tickers.contains_key(ticker)
            || auction.high_bid < AUCTION_MIN_OPENING_BID
            || auction.bid_count == 0
            || auction.close_ms < auction.opened_ms
        {
            return false;
        }
    }

    // Canonical ticker bonding curves (D-435): valid keys, exact holder supply conservation.
    let mut ticker_sums: BTreeMap<TickerKey, Amount> = BTreeMap::new();
    for ((ticker, _who), &held) in &s.meme_ticker_holders {
        if !ticker.is_valid() || !s.meme_tickers.contains_key(ticker) || held < MINE {
            return false;
        }
        let entry = ticker_sums.entry(*ticker).or_insert(0);
        let Some(next) = entry.checked_add(held) else {
            return false;
        };
        *entry = next;
    }
    for (ticker, market) in &s.meme_tickers {
        if !ticker.is_valid() || market.curve.meme_supply >= VIRTUAL_MEME {
            return false;
        }
        let held_sum = ticker_sums.remove(ticker).unwrap_or(0);
        if held_sum != market.curve.meme_supply {
            return false;
        }
    }
    ticker_sums.is_empty()
}

pub(crate) fn launch(s: &mut crate::State) -> Result<(), crate::Refusal> {
    if s.height != 1 || s.meme_markets.contains_key(&()) {
        return Err(crate::Refusal::NotAllowed);
    }
    s.meme_markets.insert(
        (),
        Market {
            opens_at: 1,
            ..Market::default()
        },
    );
    Ok(())
}

/// Enqueues a MEME curve buy or sell into this block's uniform-price batch (`State::meme_batch`, D-505).
/// Input funds (MINE on Buy, MEME on Sell) are escrowed immediately and cleared at block end.
pub(crate) fn swap(
    s: &mut crate::State,
    who: crate::AccountId,
    side: crate::Side,
    amount: Amount,
    min_out: Amount,
) -> Result<(), crate::Refusal> {
    use crate::{Refusal, Side};
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let market = s
        .meme_markets
        .get(&())
        .copied()
        .ok_or(Refusal::NoSuchProduct)?;
    if s.height < market.opens_at {
        return Err(Refusal::NotAllowed);
    }
    match side {
        Side::Buy => {
            s.debit(who, amount)?;
        }
        Side::Sell => {
            let held = s.meme_holders.get(&who).copied().unwrap_or(0);
            let remaining = held.checked_sub(amount).ok_or(Refusal::Insufficient)?;
            if remaining > 0 && remaining < MINE {
                return Err(Refusal::SpotSlippage);
            }
            if remaining == 0 {
                s.meme_holders.remove(&who);
            } else {
                s.meme_holders.insert(who, remaining);
            }
        }
    }
    s.meme_batch.push(MemeOrder {
        account: who,
        side,
        amount,
        min_out,
    });
    Ok(())
}

/// Clears all queued MEME curve orders at end of block using uniform integral batch pricing:
/// all buys clear at one uniform average price, then all sells clear at one uniform average price,
/// eliminating intra-block sandwiching (D-505).
pub(crate) fn clear_batch(s: &mut crate::State, effects: &mut Vec<crate::Effect>) {
    use crate::Side;
    use std::collections::BTreeMap;

    if s.meme_batch.is_empty() {
        return;
    }
    let orders = core::mem::take(&mut s.meme_batch);
    let Some(mut market) = s.meme_markets.get(&()).copied() else {
        // Defensively refund any queued orders if the market vanished.
        for o in orders {
            match o.side {
                Side::Buy => s.credit(o.account, o.amount),
                Side::Sell => {
                    let prev = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                    s.meme_holders
                        .insert(o.account, crate::num::add(prev, o.amount));
                }
            }
        }
        return;
    };

    let mut buys: Vec<MemeOrder> = Vec::new();
    let mut sells: Vec<MemeOrder> = Vec::new();
    for o in orders {
        match o.side {
            Side::Buy => buys.push(o),
            Side::Sell => sells.push(o),
        }
    }
    // Canonical order-independent sorting prevents intra-block ordering bias.
    buys.sort_by(|a, b| {
        a.account
            .cmp(&b.account)
            .then_with(|| a.amount.cmp(&b.amount))
            .then_with(|| a.min_out.cmp(&b.min_out))
    });
    sells.sort_by(|a, b| {
        a.account
            .cmp(&b.account)
            .then_with(|| a.amount.cmp(&b.amount))
            .then_with(|| a.min_out.cmp(&b.min_out))
    });

    let mut total_mine_in: Amount = 0;
    let mut total_meme_in: Amount = 0;
    let mut total_mine_out: Amount = 0;
    let mut total_meme_out: Amount = 0;
    let mut total_product_fees: Amount = 0;
    let mut total_mine_fees: Amount = 0;
    let mut cleared: u32 = 0;
    let mut unmet: u32 = 0;

    // 1. Uniform-price clearing for all queued buys.
    if !buys.is_empty() {
        let mut live = vec![true; buys.len()];
        let buy_result = loop {
            let mut sum_mine: Amount = 0;
            let mut overflow = false;
            for (i, o) in buys.iter().enumerate() {
                if live[i] {
                    match sum_mine.checked_add(o.amount) {
                        Some(v) => sum_mine = v,
                        None => {
                            overflow = true;
                            break;
                        }
                    }
                }
            }
            if overflow || sum_mine == 0 {
                live.fill(false);
                break None;
            }
            let Some(quote) = market.curve.buy(sum_mine, market.opens_at, s.height) else {
                live.fill(false);
                break None;
            };
            let mut outs = vec![0u128; buys.len()];
            let mut sum_out: Amount = 0;
            for (i, o) in buys.iter().enumerate() {
                if live[i] {
                    let share = checked_mul_div(quote.meme, o.amount, sum_mine).unwrap_or(0);
                    outs[i] = share;
                    sum_out = crate::num::add(sum_out, share);
                }
            }
            // Distribute sub-unit pro-rata remainder deterministically so Σ outs == quote.meme.
            let mut rem = quote.meme.saturating_sub(sum_out);
            for (i, out) in outs.iter_mut().enumerate() {
                if rem == 0 {
                    break;
                }
                if live[i] {
                    *out = crate::num::add(*out, 1);
                    rem -= 1;
                }
            }
            // Check per-order slippage and per-account minimum holding (`>= MINE`).
            let mut acct_gain: BTreeMap<crate::AccountId, Amount> = BTreeMap::new();
            for (i, o) in buys.iter().enumerate() {
                if live[i] {
                    let e = acct_gain.entry(o.account).or_insert(0);
                    *e = crate::num::add(*e, outs[i]);
                }
            }
            let mut dropped = false;
            for (i, o) in buys.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                let held = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                let after = held.checked_add(acct_gain.get(&o.account).copied().unwrap_or(0));
                if outs[i] == 0 || outs[i] < o.min_out || after.is_none_or(|b| b < MINE) {
                    live[i] = false;
                    dropped = true;
                }
            }
            if !dropped {
                break Some((sum_mine, quote, outs));
            }
        };

        if let Some((sum_mine, quote, outs)) = buy_result {
            let total_fee = crate::num::add(quote.product_fee, quote.mine_fee);
            let (emit_product, emit_mine) = if s.params.fee_router_enabled {
                crate::fee_router::route(s, crate::types::StakeToken::Meme, total_fee, effects)
                    .unwrap_or((0, 0))
            } else {
                market.product_fees = crate::num::add(market.product_fees, quote.product_fee);
                market.mine_fees = crate::num::add(market.mine_fees, quote.mine_fee);
                (quote.product_fee, quote.mine_fee)
            };
            market.curve = quote.after;
            market.last_trade = Some(Trade {
                side: Side::Buy,
                height: s.height,
                mine: sum_mine,
                meme: quote.meme,
            });
            total_mine_in = sum_mine;
            total_meme_out = quote.meme;
            total_product_fees = crate::num::add(total_product_fees, emit_product);
            total_mine_fees = crate::num::add(total_mine_fees, emit_mine);
            for (i, o) in buys.iter().enumerate() {
                if live[i] {
                    cleared += 1;
                    let prev = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                    s.meme_holders
                        .insert(o.account, crate::num::add(prev, outs[i]));
                } else {
                    unmet += 1;
                    s.credit(o.account, o.amount);
                }
            }
        } else {
            for o in buys {
                unmet += 1;
                s.credit(o.account, o.amount);
            }
        }
    }

    // 2. Uniform-price clearing for all queued sells.
    if !sells.is_empty() {
        let mut live = vec![true; sells.len()];
        let sell_result = loop {
            let mut sum_meme: Amount = 0;
            let mut overflow = false;
            for (i, o) in sells.iter().enumerate() {
                if live[i] {
                    match sum_meme.checked_add(o.amount) {
                        Some(v) => sum_meme = v,
                        None => {
                            overflow = true;
                            break;
                        }
                    }
                }
            }
            if overflow || sum_meme == 0 {
                live.fill(false);
                break None;
            }
            let Some(quote) = market.curve.sell(sum_meme, market.opens_at, s.height) else {
                live.fill(false);
                break None;
            };
            let mut outs = vec![0u128; sells.len()];
            let mut sum_out: Amount = 0;
            for (i, o) in sells.iter().enumerate() {
                if live[i] {
                    let share = checked_mul_div(quote.mine, o.amount, sum_meme).unwrap_or(0);
                    outs[i] = share;
                    sum_out = crate::num::add(sum_out, share);
                }
            }
            // Distribute sub-unit pro-rata remainder deterministically so Σ outs == quote.mine.
            let mut rem = quote.mine.saturating_sub(sum_out);
            for (i, out) in outs.iter_mut().enumerate() {
                if rem == 0 {
                    break;
                }
                if live[i] {
                    *out = crate::num::add(*out, 1);
                    rem -= 1;
                }
            }
            let mut dropped = false;
            for (i, o) in sells.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                if outs[i] == 0 || outs[i] < o.min_out {
                    live[i] = false;
                    dropped = true;
                }
            }
            // Ensure refunded sells never strand an account with a sub-1-MINE MEME balance.
            if !dropped {
                let mut refunded: BTreeMap<crate::AccountId, Amount> = BTreeMap::new();
                for (i, o) in sells.iter().enumerate() {
                    if !live[i] {
                        let e = refunded.entry(o.account).or_insert(0);
                        *e = crate::num::add(*e, o.amount);
                    }
                }
                for (i, o) in sells.iter().enumerate() {
                    if !live[i] {
                        continue;
                    }
                    let held = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                    let ref_amt = refunded.get(&o.account).copied().unwrap_or(0);
                    let post_bal = crate::num::add(held, ref_amt);
                    if post_bal > 0 && post_bal < MINE {
                        live[i] = false;
                        dropped = true;
                    }
                }
            }
            if !dropped {
                break Some((sum_meme, quote, outs));
            }
        };

        if let Some((sum_meme, quote, outs)) = sell_result {
            let total_fee = crate::num::add(quote.product_fee, quote.mine_fee);
            let (emit_product, emit_mine) = if s.params.fee_router_enabled {
                crate::fee_router::route(s, crate::types::StakeToken::Meme, total_fee, effects)
                    .unwrap_or((0, 0))
            } else {
                market.product_fees = crate::num::add(market.product_fees, quote.product_fee);
                market.mine_fees = crate::num::add(market.mine_fees, quote.mine_fee);
                (quote.product_fee, quote.mine_fee)
            };
            market.curve = quote.after;
            market.last_trade = Some(Trade {
                side: Side::Sell,
                height: s.height,
                mine: quote.mine,
                meme: sum_meme,
            });
            total_meme_in = sum_meme;
            total_mine_out = quote.mine;
            total_product_fees = crate::num::add(total_product_fees, emit_product);
            total_mine_fees = crate::num::add(total_mine_fees, emit_mine);
            for (i, o) in sells.iter().enumerate() {
                if live[i] {
                    cleared += 1;
                    s.credit(o.account, outs[i]);
                } else {
                    unmet += 1;
                    let prev = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                    s.meme_holders
                        .insert(o.account, crate::num::add(prev, o.amount));
                }
            }
        } else {
            for o in sells {
                unmet += 1;
                let prev = s.meme_holders.get(&o.account).copied().unwrap_or(0);
                s.meme_holders
                    .insert(o.account, crate::num::add(prev, o.amount));
            }
        }
    }

    s.meme_markets.insert((), market);
    if total_product_fees > 0 || total_mine_fees > 0 {
        effects.push(crate::Effect::MemeFeesAccrued {
            product: total_product_fees,
            mine: total_mine_fees,
        });
    }
    effects.push(crate::Effect::MemeBatchCleared {
        mine_in: total_mine_in,
        meme_in: total_meme_in,
        mine_out: total_mine_out,
        meme_out: total_meme_out,
        product_fees: total_product_fees,
        mine_fees: total_mine_fees,
        cleared,
        unmet,
    });
}

fn credit_meme_venue_fee(
    s: &mut crate::State,
    market: &mut TickerMarket,
    payer: crate::AccountId,
    fee: Amount,
    effects: &mut Vec<crate::Effect>,
) -> Result<(), crate::Refusal> {
    if fee == 0 {
        return Ok(());
    }
    if s.biz_pools
        .contains_key(&crate::types::business_ids::MEME)
    {
        crate::biz::credit_venue_fees(
            s,
            crate::types::business_ids::MEME,
            payer,
            0,
            fee,
            payer,
            effects,
        )?;
    } else if s.params.fee_router_enabled {
        crate::fee_router::route(s, crate::types::StakeToken::Meme, fee, effects)?;
    } else {
        let (product_fee, mine_fee) = split_fee(fee);
        market.product_fees = crate::num::add(market.product_fees, product_fee);
        market.mine_fees = crate::num::add(market.mine_fees, mine_fee);
    }
    Ok(())
}

fn credit_meme_venue_fee_or_fallback(
    s: &mut crate::State,
    market: &mut TickerMarket,
    payer: crate::AccountId,
    fee: Amount,
    effects: &mut Vec<crate::Effect>,
) {
    if fee == 0 {
        return;
    }
    if credit_meme_venue_fee(s, market, payer, fee, effects).is_ok() {
        return;
    }
    if s.params.fee_router_enabled
        && crate::fee_router::route(s, crate::types::StakeToken::Meme, fee, effects).is_ok()
    {
        return;
    }
    let (product_fee, mine_fee) = split_fee(fee);
    market.product_fees = crate::num::add(market.product_fees, product_fee);
    market.mine_fees = crate::num::add(market.mine_fees, mine_fee);
}

/// Opens a new canonical ticker English auction (`TxBody::MemeOpenAuction`, D-435).
///
/// Enforces global ticker uniqueness (`Refusal::AlreadyExists`), ordinary `MINE` only (`>= 5 MINE`),
/// and a deterministic `5`-minute (`300s`) initial close clock.
pub(crate) fn open_auction(
    s: &mut crate::State,
    who: crate::AccountId,
    raw_ticker: &str,
    opening_bid_wei: Amount,
    effects: &mut Vec<crate::Effect>,
) -> Result<(), crate::Refusal> {
    use crate::Refusal;
    if s.is_service_key(&who) || s.params.keys.bots.contains(&who) {
        return Err(Refusal::NotAllowed);
    }
    let ticker = TickerKey::normalize(raw_ticker)?;
    if opening_bid_wei == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if s.meme_auctions.contains_key(&ticker) || s.meme_tickers.contains_key(&ticker) {
        return Err(Refusal::AlreadyExists);
    }
    let min_opening = opening_min_bid_at(
        s.meme_trailing_clearing_price,
        s.meme_last_settled_ms,
        s.time_ms,
    );
    if opening_bid_wei < min_opening {
        return Err(Refusal::BadParam);
    }
    // Debits ordinary MINE only (`account.mine`); bound starter MINE cannot bid.
    s.debit(who, opening_bid_wei)?;
    let close_ms = s.time_ms.saturating_add(AUCTION_DURATION_MS);
    s.meme_auctions.insert(
        ticker,
        MemeAuction {
            opener: who,
            high_bidder: who,
            high_bid: opening_bid_wei,
            opened_ms: s.time_ms,
            close_ms,
            bid_count: 1,
        },
    );
    effects.push(crate::Effect::MemeAuctionOpened {
        ticker,
        opener: who,
        opening_bid: opening_bid_wei,
        close_ms,
    });
    Ok(())
}

/// Places a higher ordinary-MINE bid on an open canonical ticker auction (`TxBody::MemeBid`, D-435).
///
/// Enforces `>= +5%` (min `+1 MINE`) step over the current high bid, refunds the previous high
/// bidder immediately in the same block (`0` wei drift), and extends `close_ms` by `+60s` whenever
/// the bid lands inside the final `60s` (anti-snipe).
pub(crate) fn bid(
    s: &mut crate::State,
    who: crate::AccountId,
    raw_ticker: &str,
    bid_wei: Amount,
    effects: &mut Vec<crate::Effect>,
) -> Result<(), crate::Refusal> {
    use crate::Refusal;
    if s.is_service_key(&who) || s.params.keys.bots.contains(&who) {
        return Err(Refusal::NotAllowed);
    }
    let ticker = TickerKey::normalize(raw_ticker)?;
    if bid_wei == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let mut auction = s
        .meme_auctions
        .get(&ticker)
        .copied()
        .ok_or(Refusal::NoSuchProduct)?;
    if s.time_ms >= auction.close_ms {
        return Err(Refusal::NotInWindow);
    }
    let min_bid = min_next_bid(auction.high_bid).ok_or(Refusal::BadParam)?;
    if bid_wei < min_bid {
        return Err(Refusal::BadParam);
    }
    let prev_bidder = auction.high_bidder;
    let prev_bid = auction.high_bid;
    // Ordinary MINE only; atomic refund to previous high bidder in the same block.
    if who == prev_bidder {
        s.debit(who, bid_wei - prev_bid)?;
    } else {
        s.debit(who, bid_wei)?;
        s.credit(prev_bidder, prev_bid);
    }
    if s.time_ms.saturating_add(AUCTION_ANTI_SNIPE_WINDOW_MS) >= auction.close_ms {
        auction.close_ms = auction.close_ms.saturating_add(AUCTION_ANTI_SNIPE_EXTEND_MS);
    }
    auction.high_bidder = who;
    auction.high_bid = bid_wei;
    auction.bid_count = auction.bid_count.saturating_add(1);
    s.meme_auctions.insert(ticker, auction);
    effects.push(crate::Effect::MemeAuctionBid {
        ticker,
        bidder: who,
        bid: bid_wei,
        refunded_bidder: prev_bidder,
        refunded_amount: prev_bid,
        close_ms: auction.close_ms,
    });
    Ok(())
}

/// Permissionlessly finalizes an expired canonical ticker auction (`TxBody::MemeFinalizeAuction`, D-435):
/// - `20%` (`2_000 bps`) of the winning bid routes immediately into `BusinessId(6)` (`07 MEME`) via
///   `Hybrid Design B` (`50% veMINE / 40% grad_escrow[MEME] / 10% veMEME`), issuing `MEME`
///   earn-first participation units to the winner;
/// - `80%` executes atomically as the opening reserve/buy on the ticker's locked canonical
///   `meme_curve.rs` bonding curve, and updates `meme_trailing_clearing_price`.
pub(crate) fn finalize_auction(
    s: &mut crate::State,
    who: crate::AccountId,
    raw_ticker: &str,
    effects: &mut Vec<crate::Effect>,
) -> Result<(), crate::Refusal> {
    use crate::Refusal;
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let ticker = TickerKey::normalize(raw_ticker)?;
    let auction = s
        .meme_auctions
        .get(&ticker)
        .copied()
        .ok_or(Refusal::NoSuchProduct)?;
    if s.time_ms < auction.close_ms {
        return Err(Refusal::NotInWindow);
    }
    if s.meme_tickers.contains_key(&ticker) {
        return Err(Refusal::AlreadyExists);
    }
    let winning_bid = auction.high_bid;
    let protocol_fee = fee_of_bps(winning_bid, AUCTION_PROTOCOL_FEE_BPS).ok_or(Refusal::BadParam)?;
    let curve_reserve = winning_bid
        .checked_sub(protocol_fee)
        .ok_or(Refusal::BadParam)?;
    let (curve, opening_tokens) = Curve::default()
        .seed_opening(curve_reserve)
        .ok_or(Refusal::BadParam)?;
    if opening_tokens < MINE {
        return Err(Refusal::BadParam);
    }

    let mut market = TickerMarket {
        winner: auction.high_bidder,
        winning_bid,
        opens_at: s.height,
        curve,
        product_fees: 0,
        mine_fees: 0,
        last_trade: Some(Trade {
            side: crate::Side::Buy,
            height: s.height,
            mine: curve_reserve,
            meme: opening_tokens,
        }),
    };
    // Route 20% protocol fee into BusinessId(6) (07 MEME) before committing state removal.
    credit_meme_venue_fee(s, &mut market, auction.high_bidder, protocol_fee, effects)?;

    s.meme_auctions.remove(&ticker);
    s.meme_tickers.insert(ticker, market);
    s.meme_ticker_holders
        .insert((ticker, auction.high_bidder), opening_tokens);
    let decayed_prev = decayed_trailing_price(
        s.meme_trailing_clearing_price,
        s.meme_last_settled_ms,
        s.time_ms,
    );
    s.meme_trailing_clearing_price = next_trailing_clearing_price(decayed_prev, winning_bid);
    s.meme_last_settled_ms = s.time_ms;
    effects.push(crate::Effect::MemeAuctionFinalized {
        ticker,
        winner: auction.high_bidder,
        winning_bid,
        protocol_fee,
        curve_reserve,
        opening_tokens,
    });
    Ok(())
}

/// Enqueues a canonical ticker curve buy or sell into this block's uniform-price batch
/// (`State::meme_ticker_batch`, D-435 / D-505). Pays `1%` (`100 bps`) ongoing fee on settlement.
pub(crate) fn ticker_swap(
    s: &mut crate::State,
    who: crate::AccountId,
    raw_ticker: &str,
    side: crate::Side,
    amount: Amount,
    min_out: Amount,
) -> Result<(), crate::Refusal> {
    use crate::{Refusal, Side};
    if s.is_service_key(&who) || s.params.keys.bots.contains(&who) {
        return Err(Refusal::NotAllowed);
    }
    let ticker = TickerKey::normalize(raw_ticker)?;
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let market = s
        .meme_tickers
        .get(&ticker)
        .copied()
        .ok_or(Refusal::NoSuchProduct)?;
    if s.height < market.opens_at {
        return Err(Refusal::NotAllowed);
    }
    match side {
        Side::Buy => {
            s.debit(who, amount)?;
        }
        Side::Sell => {
            let held = s
                .meme_ticker_holders
                .get(&(ticker, who))
                .copied()
                .unwrap_or(0);
            let remaining = held.checked_sub(amount).ok_or(Refusal::Insufficient)?;
            if remaining > 0 && remaining < MINE {
                return Err(Refusal::SpotSlippage);
            }
            if remaining == 0 {
                s.meme_ticker_holders.remove(&(ticker, who));
            } else {
                s.meme_ticker_holders.insert((ticker, who), remaining);
            }
        }
    }
    s.meme_ticker_batch.push(TickerOrder {
        ticker,
        account: who,
        side,
        amount,
        min_out,
    });
    Ok(())
}

/// Clears all queued canonical ticker curve orders at end of block using per-ticker uniform
/// integral batch pricing at the flat `1%` (`100 bps`) ongoing fee, routing every fee wei into
/// `BusinessId(6)` (`07 MEME`, `Hybrid Design B`) and issuing `MEME` participation units per trader.
pub(crate) fn clear_ticker_batch(s: &mut crate::State, effects: &mut Vec<crate::Effect>) {
    use crate::Side;
    use std::collections::BTreeMap;

    if s.meme_ticker_batch.is_empty() {
        return;
    }
    let orders = core::mem::take(&mut s.meme_ticker_batch);
    let mut by_ticker: BTreeMap<TickerKey, Vec<TickerOrder>> = BTreeMap::new();
    for o in orders {
        by_ticker.entry(o.ticker).or_default().push(o);
    }

    for (ticker, ticker_orders) in by_ticker {
        let Some(mut market) = s.meme_tickers.get(&ticker).copied() else {
            for o in ticker_orders {
                match o.side {
                    Side::Buy => s.credit(o.account, o.amount),
                    Side::Sell => {
                        let prev = s
                            .meme_ticker_holders
                            .get(&(ticker, o.account))
                            .copied()
                            .unwrap_or(0);
                        s.meme_ticker_holders
                            .insert((ticker, o.account), crate::num::add(prev, o.amount));
                    }
                }
            }
            continue;
        };

        let mut buys: Vec<TickerOrder> = Vec::new();
        let mut sells: Vec<TickerOrder> = Vec::new();
        for o in ticker_orders {
            match o.side {
                Side::Buy => buys.push(o),
                Side::Sell => sells.push(o),
            }
        }
        buys.sort_by(|a, b| {
            a.account
                .cmp(&b.account)
                .then_with(|| a.amount.cmp(&b.amount))
                .then_with(|| a.min_out.cmp(&b.min_out))
        });
        sells.sort_by(|a, b| {
            a.account
                .cmp(&b.account)
                .then_with(|| a.amount.cmp(&b.amount))
                .then_with(|| a.min_out.cmp(&b.min_out))
        });

        let mut total_mine_in: Amount = 0;
        let mut total_meme_in: Amount = 0;
        let mut total_mine_out: Amount = 0;
        let mut total_meme_out: Amount = 0;
        let mut total_fees: Amount = 0;
        let mut cleared: u32 = 0;
        let mut unmet: u32 = 0;

        // 1. Uniform-price clearing for buys (`100 bps` = 1% flat fee).
        if !buys.is_empty() {
            let mut live = vec![true; buys.len()];
            let buy_result = loop {
                let mut sum_mine: Amount = 0;
                let mut overflow = false;
                for (i, o) in buys.iter().enumerate() {
                    if live[i] {
                        match sum_mine.checked_add(o.amount) {
                            Some(v) => sum_mine = v,
                            None => {
                                overflow = true;
                                break;
                            }
                        }
                    }
                }
                if overflow || sum_mine == 0 {
                    live.fill(false);
                    break None;
                }
                let Some(quote) = market.curve.buy_flat(sum_mine, BASE_FEE_BPS) else {
                    live.fill(false);
                    break None;
                };
                let mut outs = vec![0u128; buys.len()];
                let mut sum_out: Amount = 0;
                for (i, o) in buys.iter().enumerate() {
                    if live[i] {
                        let share = checked_mul_div(quote.meme, o.amount, sum_mine).unwrap_or(0);
                        outs[i] = share;
                        sum_out = crate::num::add(sum_out, share);
                    }
                }
                let mut rem = quote.meme.saturating_sub(sum_out);
                for (i, out) in outs.iter_mut().enumerate() {
                    if rem == 0 {
                        break;
                    }
                    if live[i] {
                        *out = crate::num::add(*out, 1);
                        rem -= 1;
                    }
                }
                let mut acct_gain: BTreeMap<crate::AccountId, Amount> = BTreeMap::new();
                for (i, o) in buys.iter().enumerate() {
                    if live[i] {
                        let e = acct_gain.entry(o.account).or_insert(0);
                        *e = crate::num::add(*e, outs[i]);
                    }
                }
                let mut dropped = false;
                for (i, o) in buys.iter().enumerate() {
                    if !live[i] {
                        continue;
                    }
                    let held = s
                        .meme_ticker_holders
                        .get(&(ticker, o.account))
                        .copied()
                        .unwrap_or(0);
                    let after = held.checked_add(acct_gain.get(&o.account).copied().unwrap_or(0));
                    if outs[i] == 0 || outs[i] < o.min_out || after.is_none_or(|b| b < MINE) {
                        live[i] = false;
                        dropped = true;
                    }
                }
                if !dropped {
                    break Some((sum_mine, quote, outs));
                }
            };

            if let Some((sum_mine, quote, outs)) = buy_result {
                let batch_fee = crate::num::add(quote.product_fee, quote.mine_fee);
                let mut fee_shares = vec![0u128; buys.len()];
                let mut sum_fee_shares: Amount = 0;
                for (i, o) in buys.iter().enumerate() {
                    if live[i] {
                        let share = checked_mul_div(batch_fee, o.amount, sum_mine).unwrap_or(0);
                        fee_shares[i] = share;
                        sum_fee_shares = crate::num::add(sum_fee_shares, share);
                    }
                }
                let mut fee_rem = batch_fee.saturating_sub(sum_fee_shares);
                for (i, fs) in fee_shares.iter_mut().enumerate() {
                    if fee_rem == 0 {
                        break;
                    }
                    if live[i] {
                        *fs = crate::num::add(*fs, 1);
                        fee_rem -= 1;
                    }
                }
                for (i, o) in buys.iter().enumerate() {
                    if live[i] {
                        credit_meme_venue_fee_or_fallback(
                            s,
                            &mut market,
                            o.account,
                            fee_shares[i],
                            effects,
                        );
                        cleared += 1;
                        let prev = s
                            .meme_ticker_holders
                            .get(&(ticker, o.account))
                            .copied()
                            .unwrap_or(0);
                        s.meme_ticker_holders
                            .insert((ticker, o.account), crate::num::add(prev, outs[i]));
                    } else {
                        unmet += 1;
                        s.credit(o.account, o.amount);
                    }
                }
                market.curve = quote.after;
                market.last_trade = Some(Trade {
                    side: Side::Buy,
                    height: s.height,
                    mine: sum_mine,
                    meme: quote.meme,
                });
                total_mine_in = sum_mine;
                total_meme_out = quote.meme;
                total_fees = crate::num::add(total_fees, batch_fee);
            } else {
                for o in buys {
                    unmet += 1;
                    s.credit(o.account, o.amount);
                }
            }
        }

        // 2. Uniform-price clearing for sells (`100 bps` = 1% flat fee).
        if !sells.is_empty() {
            let mut live = vec![true; sells.len()];
            let sell_result = loop {
                let mut sum_meme: Amount = 0;
                let mut overflow = false;
                for (i, o) in sells.iter().enumerate() {
                    if live[i] {
                        match sum_meme.checked_add(o.amount) {
                            Some(v) => sum_meme = v,
                            None => {
                                overflow = true;
                                break;
                            }
                        }
                    }
                }
                if overflow || sum_meme == 0 {
                    live.fill(false);
                    break None;
                }
                let Some(quote) = market.curve.sell_flat(sum_meme, BASE_FEE_BPS) else {
                    live.fill(false);
                    break None;
                };
                let mut outs = vec![0u128; sells.len()];
                let mut sum_out: Amount = 0;
                for (i, o) in sells.iter().enumerate() {
                    if live[i] {
                        let share = checked_mul_div(quote.mine, o.amount, sum_meme).unwrap_or(0);
                        outs[i] = share;
                        sum_out = crate::num::add(sum_out, share);
                    }
                }
                let mut rem = quote.mine.saturating_sub(sum_out);
                for (i, out) in outs.iter_mut().enumerate() {
                    if rem == 0 {
                        break;
                    }
                    if live[i] {
                        *out = crate::num::add(*out, 1);
                        rem -= 1;
                    }
                }
                let mut dropped = false;
                for (i, o) in sells.iter().enumerate() {
                    if !live[i] {
                        continue;
                    }
                    if outs[i] == 0 || outs[i] < o.min_out {
                        live[i] = false;
                        dropped = true;
                    }
                }
                if !dropped {
                    let mut refunded: BTreeMap<crate::AccountId, Amount> = BTreeMap::new();
                    for (i, o) in sells.iter().enumerate() {
                        if !live[i] {
                            let e = refunded.entry(o.account).or_insert(0);
                            *e = crate::num::add(*e, o.amount);
                        }
                    }
                    for (i, o) in sells.iter().enumerate() {
                        if !live[i] {
                            continue;
                        }
                        let held = s
                            .meme_ticker_holders
                            .get(&(ticker, o.account))
                            .copied()
                            .unwrap_or(0);
                        let ref_amt = refunded.get(&o.account).copied().unwrap_or(0);
                        let post_bal = crate::num::add(held, ref_amt);
                        if post_bal > 0 && post_bal < MINE {
                            live[i] = false;
                            dropped = true;
                        }
                    }
                }
                if !dropped {
                    break Some((sum_meme, quote, outs));
                }
            };

            if let Some((sum_meme, quote, outs)) = sell_result {
                let batch_fee = crate::num::add(quote.product_fee, quote.mine_fee);
                let mut fee_shares = vec![0u128; sells.len()];
                let mut sum_fee_shares: Amount = 0;
                for (i, o) in sells.iter().enumerate() {
                    if live[i] {
                        let share = checked_mul_div(batch_fee, o.amount, sum_meme).unwrap_or(0);
                        fee_shares[i] = share;
                        sum_fee_shares = crate::num::add(sum_fee_shares, share);
                    }
                }
                let mut fee_rem = batch_fee.saturating_sub(sum_fee_shares);
                for (i, fs) in fee_shares.iter_mut().enumerate() {
                    if fee_rem == 0 {
                        break;
                    }
                    if live[i] {
                        *fs = crate::num::add(*fs, 1);
                        fee_rem -= 1;
                    }
                }
                for (i, o) in sells.iter().enumerate() {
                    if live[i] {
                        credit_meme_venue_fee_or_fallback(
                            s,
                            &mut market,
                            o.account,
                            fee_shares[i],
                            effects,
                        );
                        cleared += 1;
                        s.credit(o.account, outs[i]);
                    } else {
                        unmet += 1;
                        let prev = s
                            .meme_ticker_holders
                            .get(&(ticker, o.account))
                            .copied()
                            .unwrap_or(0);
                        s.meme_ticker_holders
                            .insert((ticker, o.account), crate::num::add(prev, o.amount));
                    }
                }
                market.curve = quote.after;
                market.last_trade = Some(Trade {
                    side: Side::Sell,
                    height: s.height,
                    mine: quote.mine,
                    meme: sum_meme,
                });
                total_meme_in = sum_meme;
                total_mine_out = quote.mine;
                total_fees = crate::num::add(total_fees, batch_fee);
            } else {
                for o in sells {
                    unmet += 1;
                    let prev = s
                        .meme_ticker_holders
                        .get(&(ticker, o.account))
                        .copied()
                        .unwrap_or(0);
                    s.meme_ticker_holders
                        .insert((ticker, o.account), crate::num::add(prev, o.amount));
                }
            }
        }

        s.meme_tickers.insert(ticker, market);
        effects.push(crate::Effect::MemeTickerBatchCleared {
            ticker,
            mine_in: total_mine_in,
            meme_in: total_meme_in,
            mine_out: total_mine_out,
            meme_out: total_meme_out,
            fees: total_fees,
            cleared,
            unmet,
        });
    }
}
