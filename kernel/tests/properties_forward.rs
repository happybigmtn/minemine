//! The forward's arithmetic, for every input a strategy can make (GDD 9.5;
//! `docs/build/FORWARD-BUILD.md`, section 4). These are the properties the conservation
//! invariant rests on: a trade never empties a side of the pool or lowers its product, a round
//! trip never returns more than went in, a share is never paid more than its set, and a
//! settled contract's reserve covers every way its shares can be divided among accounts.

use mine_kernel::forward::{self, buy_pay, close, open, sell_pay, set_of, FLOOR_MOST, PRICE_MOST};
use mine_kernel::num::cmp_products;
use mine_kernel::{Amount, Side};
use proptest::prelude::*;
use std::cmp::Ordering;

/// All MINE: 10^27 units.
const ALL: Amount = 1_000_000_000_000_000_000_000_000_000;

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![Just(Side::Buy), Just(Side::Sell)]
}

/// A floor, from the smallest to the highest a contract may have.
fn floor() -> impl Strategy<Value = Amount> {
    prop_oneof![
        1..=FLOOR_MOST,
        1u128..=1_000_000_000_000,
        Just(500_000_000u128),
        Just(FLOOR_MOST)
    ]
}

/// A pool whose sets hold no more than all MINE, lopsided or not.
fn pool(set: Amount) -> impl Strategy<Value = (Amount, Amount)> {
    let most = (ALL / set.max(1)).max(2);
    (1..=most, 1..=most)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4_000, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Opening a position: the pool keeps both sides and its product, the account pays no more
    /// than it offered, and it receives at least one share for each set it paid for.
    #[test]
    fn opening_never_empties_the_pool_or_lowers_its_product(
        (set, (buy, sell)) in floor().prop_map(set_of).prop_flat_map(|set| (Just(set), pool(set))),
        side in side(), offer in 0..=ALL, fee in 0u32..=100,
    ) {
        let Some(o) = open(buy, sell, set, side, offer, fee) else {
            // Refused only where the offer mints no whole set.
            prop_assert!((offer - offer * fee as u128 / 10_000) / set == 0);
            return Ok(());
        };
        prop_assert!(o.pool_buy >= 1 && o.pool_sell >= 1);
        prop_assert!(cmp_products(o.pool_buy, o.pool_sell, buy, sell) != Ordering::Less);
        prop_assert!(o.cost == o.sets * set && o.cost + o.fee <= offer);
        prop_assert!(o.shares >= o.sets);
        // Shares are conserved: the sets minted are what the account took and the pool gained.
        let (gained, lost) = match side {
            Side::Buy => (o.pool_sell - sell, buy - o.pool_buy),
            Side::Sell => (o.pool_buy - buy, sell - o.pool_sell),
        };
        prop_assert_eq!(gained, o.sets);
        prop_assert_eq!(o.shares, o.sets + lost);
        // Rounding is the pool's by less than one share: one share more would lower its product.
        let (kept, grown) = match side {
            Side::Buy => (o.pool_buy, o.pool_sell),
            Side::Sell => (o.pool_sell, o.pool_buy),
        };
        prop_assert!(cmp_products(kept - 1, grown, buy, sell) == Ordering::Less);
    }

    /// Closing shares: the same, and the sets taken back are the most the pool's product allows.
    #[test]
    fn closing_never_empties_the_pool_or_lowers_its_product(
        (set, (buy, sell)) in floor().prop_map(set_of).prop_flat_map(|set| (Just(set), pool(set))),
        side in side(), shares in 1..=ALL / 1_000_000, fee in 0u32..=100,
    ) {
        let c = close(buy, sell, set, side, shares, fee).expect("a pool with both sides closes");
        prop_assert!(c.pool_buy >= 1 && c.pool_sell >= 1);
        prop_assert!(cmp_products(c.pool_buy, c.pool_sell, buy, sell) != Ordering::Less);
        prop_assert!(c.sets <= shares && c.gross == c.sets * set && c.fee <= c.gross);
        let (same, other) = match side {
            Side::Buy => (c.pool_buy, c.pool_sell),
            Side::Sell => (c.pool_sell, c.pool_buy),
        };
        // One more set would lower the product, or there is none to take.
        prop_assert!(
            other == 1 || c.sets == shares
                || cmp_products(other - 1, same - 1, buy, sell) == Ordering::Less
        );
    }

    /// A round trip, with no fee at all, never returns more MINE than went in: trading with
    /// oneself against the maker cannot take from it.
    #[test]
    fn a_round_trip_never_returns_more_than_went_in(
        (set, (buy, sell)) in floor().prop_map(set_of).prop_flat_map(|set| (Just(set), pool(set))),
        side in side(), offer in 0..=ALL,
    ) {
        let Some(o) = open(buy, sell, set, side, offer, 0) else { return Ok(()) };
        let c = close(o.pool_buy, o.pool_sell, set, side, o.shares, 0).unwrap();
        prop_assert!(c.gross <= o.cost);
        prop_assert!(cmp_products(c.pool_buy, c.pool_sell, buy, sell) != Ordering::Less);
    }

    /// At any settlement price, zero and the largest among them: a share is paid no more than
    /// its set, a Buy and a Sell share together are paid their set less at most one unit, and
    /// nothing is ever owed.
    #[test]
    fn a_share_is_never_paid_more_than_its_set(
        floor in floor(), raw in any::<u128>(),
        price in prop_oneof![0..=PRICE_MOST, Just(0u128), Just(Amount::MAX), 0u128..=4_000_000_000],
    ) {
        // As many shares as all MINE could back at this floor, or fewer.
        let set = set_of(floor);
        let shares = raw % (ALL / set + 1);
        let all = shares * set;
        let (buy, sell) = (buy_pay(shares, set, floor, price), sell_pay(shares, set, floor, price));
        prop_assert!(buy <= all && sell <= all);
        prop_assert!(buy + sell <= all);
        prop_assert!(buy + sell + 1 >= all || shares == 0);
        // A higher price never pays a Buy share less or a Sell share more.
        let higher = price.saturating_add(price / 7 + 1);
        prop_assert!(buy_pay(shares, set, floor, higher) >= buy);
        prop_assert!(sell_pay(shares, set, floor, higher) <= sell);
    }

    /// What a settlement sets aside covers every division of the shares among accounts: paying
    /// the parts never takes more than paying the whole, and falls short of it by less than one
    /// unit a part.
    #[test]
    fn the_parts_of_a_holding_are_paid_no_more_than_the_whole(
        floor in floor(), price in 0..=PRICE_MOST,
        raw in proptest::collection::vec(any::<u128>(), 1..12),
    ) {
        // Parts that all MINE could back together at this floor.
        let set = set_of(floor);
        let parts: Vec<Amount> = raw.iter().map(|n| n % (ALL / set / 12 + 1)).collect();
        let whole: Amount = parts.iter().sum();
        for pay in [buy_pay as fn(Amount, Amount, Amount, Amount) -> Amount, sell_pay] {
            let apart: Amount = parts.iter().map(|n| pay(*n, set, floor, price)).sum();
            let together = pay(whole, set, floor, price);
            prop_assert!(apart <= together);
            prop_assert!(together - apart < parts.len() as Amount);
        }
    }

    /// A step of the floor leaves a buyer's total where it was and a seller's payout where it
    /// was, at every price at or over the new floor.
    #[test]
    fn a_step_of_the_floor_changes_no_payout_over_the_new_floor(
        old in 1u128..=1_000_000_000_000, up in 1u128..=5_000, shares in 1u128..=1_000_000_000_000,
        over in 0u128..=1_000_000,
    ) {
        let new = old + old * up / 1_000 + 1;
        prop_assume!(new <= FLOOR_MOST);
        let (set_old, set_new) = (set_of(old), set_of(new));
        let price = new + new * over / 1_000;
        let between = shares * (set_old - set_new);
        prop_assert_eq!(
            between + buy_pay(shares, set_new, new, price),
            buy_pay(shares, set_old, old, price)
        );
        // A Sell share is paid `shares * SCALE / price`, held to its set: the new set binds
        // only where the price is within rounding of the new floor.
        let (before, after) = (sell_pay(shares, set_old, old, price), sell_pay(shares, set_new, new, price));
        prop_assert!(after <= before && before - after <= shares);
    }

    /// The price a pool shows is never under the floor, and the mean of daily prices is never
    /// under it either.
    #[test]
    fn no_price_is_under_the_floor(
        floor in floor(), buy in 1u128..=ALL, sell in 0u128..=ALL,
        prices in proptest::collection::vec(0u128..=PRICE_MOST, 0..31),
    ) {
        prop_assert!(forward::price_of(floor, buy, sell) >= floor);
        prop_assert!(forward::mean(&prices, floor, 0) >= floor);
    }
}
