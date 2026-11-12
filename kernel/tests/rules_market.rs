//! The Ember's pool, a block's batch, the bank, waiting swaps, the announcement of the Big Bang and
//! the last batch (GDD 9.5, 9.8, 9.10; invariants 12 and 13), one rule a test.

mod common;

use common::*;
use mine_kernel::invariants::total_embers;
use mine_kernel::state::Waiting;
use mine_kernel::{
    Amount, Asset, ChainInput, Effect, Item, Params, Refusal, RuleAccount, TxBody, EMBER, MINE,
};

/// The pool's Embers at genesis.
const X0: Amount = 100_000 * EMBER;
/// The pool's MINE at genesis.
const Y0: Amount = 100_000_000 * MINE;

/// The settled parameters with the swap fee given, account 1 with 15,000 MINE and accounts 2 to 4
/// with 3,750 MINE each. The pool is as at genesis.
fn market(fee_bps: u32) -> Chain {
    let mut p = settled();
    p.swap_fee_bps = fee_bps;
    let mut c = Chain::new(p);
    c.fund(&[(u(1), 60)]);
    c.fund(&[(u(2), 15), (u(3), 15), (u(4), 15)]);
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0, Y0));
    c
}

fn wait(sell: Asset, amount: Amount, min_out: Amount, then_stake: bool) -> TxBody {
    TxBody::SetWaiting {
        sell,
        amount,
        min_out,
        then_stake,
    }
}

/// Whether the pool's product is at least what it was.
fn product_did_not_fall(before: &Chain, after: &Chain) -> bool {
    // x1 * y1 >= x0 * y0 exactly when floor(x1 * y1 / x0) >= y0.
    ratio(after.s.pool.embers, after.s.pool.mine, before.s.pool.embers) >= before.s.pool.mine
}

/// A chain whose pool holds the given reserves at genesis, with no swap fee, and one account that
/// has mined 60 million MINE in one hour of a much larger schedule.
fn deep(pool_embers: Amount, pool_mine: Amount) -> Chain {
    let mut p: Params = settled();
    p.swap_fee_bps = 0;
    p.pool_embers = pool_embers;
    p.pool_mine = pool_mine;
    p.epoch_pool = 60_000_000 * MINE;
    p.mined_cap = 2 * 60_000_000 * MINE * 15_000;
    p.all_mine = pool_mine + 2 * p.mined_cap;
    let mut c = Chain::new(p);
    c.mine(&[(u(1), ALL_MINUTES)]);
    assert_eq!(c.mine_of(u(1)), 60_000_000 * MINE);
    c
}

// ---- The pool ----

#[test]
fn selling_25_000_embers_into_100_000_and_100_million_leaves_125_000_and_80_million() {
    // Begin from the mirror image, so that the account can buy its 25,000 Embers from the pool.
    let mut c = deep(125_000 * EMBER, 80_000_000 * MINE);
    let effects = c.run(u(1), swap(Asset::Mine, 20_000_000 * MINE, 25_000 * EMBER));
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 20_000_000 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: 25_000 * EMBER,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0, Y0));
    assert_eq!(c.embers_of(u(1)), 25_000 * EMBER);

    let effects = c.run(u(1), swap(Asset::Ember, 25_000 * EMBER, 20_000_000 * MINE));
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: 25_000 * EMBER,
            mine_out: 20_000_000 * MINE,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(
        (c.s.pool.embers, c.s.pool.mine),
        (125_000 * EMBER, 80_000_000 * MINE)
    );
    assert_eq!((c.mine_of(u(1)), c.embers_of(u(1))), (60_000_000 * MINE, 0));
}

#[test]
fn selling_100_000_embers_into_100_000_and_100_million_leaves_200_000_and_50_million() {
    let mut c = deep(200_000 * EMBER, 50_000_000 * MINE);
    c.run(u(1), swap(Asset::Mine, 50_000_000 * MINE, 0));
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0, Y0));
    assert_eq!(c.embers_of(u(1)), 100_000 * EMBER);
    let effects = c.run(u(1), swap(Asset::Ember, 100_000 * EMBER, 0));
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: 100_000 * EMBER,
            mine_out: 50_000_000 * MINE,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(
        (c.s.pool.embers, c.s.pool.mine),
        (200_000 * EMBER, 50_000_000 * MINE)
    );
    assert_eq!(c.mine_of(u(1)), 60_000_000 * MINE);
}

#[test]
fn a_swaps_funds_are_taken_when_it_is_sent_and_it_is_paid_when_the_batch_clears() {
    let mut c = market(0);
    let before = c.clone();
    let effects = c.run(u(2), swap(Asset::Mine, 1_000 * MINE, 0));
    let out = ratio(1_000 * MINE, X0, Y0 + 1_000 * MINE);
    // A little under one Ember: the sale moved the price against itself.
    assert!(out < EMBER && out > 99_998 * EMBER / 100_000);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 1_000 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: out,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!((c.mine_of(u(2)), c.embers_of(u(2))), (2_750 * MINE, out));
    assert_eq!(
        (c.s.pool.embers, c.s.pool.mine),
        (X0 - out, Y0 + 1_000 * MINE)
    );
    assert!(c.s.batch.is_empty());
    assert!(product_did_not_fall(&before, &c));
}

#[test]
fn two_opposite_swaps_in_one_block_get_the_same_price_whatever_their_order() {
    let mut c = market(0);
    c.run(u(2), swap(Asset::Mine, 3_000 * MINE, 0));
    let before = c.clone();
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let (sold_mine, sold_embers) = (1_000 * MINE, EMBER);
    let (mine_3, embers_2) = (c.mine_of(u(3)), c.embers_of(u(2)));
    let items = c.txs(&[
        (u(3), swap(Asset::Mine, sold_mine, 0)),
        (u(2), swap(Asset::Ember, sold_embers, 0)),
    ]);
    let mut reversed = c.clone();
    let effects = c.block(items.clone());
    // One price for both: (pool MINE + MINE sold) for (pool Embers + Embers sold).
    let (x1, y1) = (x + sold_embers, y + sold_mine);
    let embers_out = ratio(sold_mine, x1, y1);
    let mine_out = ratio(sold_embers, y1, x1);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: sold_mine,
            embers_in: sold_embers,
            mine_out,
            embers_out,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 2,
            unmet: 0,
        }]
    );
    assert_eq!(c.embers_of(u(3)), embers_out);
    assert_eq!(c.mine_of(u(3)), mine_3 - sold_mine);
    assert_eq!(c.embers_of(u(2)), embers_2 - sold_embers);
    assert_eq!(
        (c.s.pool.embers, c.s.pool.mine),
        (x1 - embers_out, y1 - mine_out)
    );
    // The buyer of Embers did better than alone, because the seller of Embers met it.
    assert!(embers_out > ratio(sold_mine, x, y + sold_mine));
    // What one paid for an Ember is what the other was paid for one: about 1,000.06 MINE, and the
    // two differ only by the rounding down of each payout to a unit (under 2,000 units of MINE an
    // Ember here, where a unit of Embers is worth about 1,000 units of MINE).
    let paid = ratio(sold_mine, EMBER, embers_out);
    let received = ratio(mine_out, EMBER, sold_embers);
    assert!(
        paid.abs_diff(received) <= 2_000,
        "{paid} against {received}"
    );
    assert!(paid > 1_000 * MINE && paid < 1_001 * MINE);
    assert!(product_did_not_fall(&before, &c));
    // Order inside a block means nothing.
    let mut swapped = items;
    swapped.reverse();
    reversed.block(swapped);
    assert_eq!(reversed.s, c.s);
}

#[test]
fn a_swap_whose_least_is_not_met_moves_nothing() {
    let mut c = market(0);
    let out = ratio(1_000 * MINE, X0, Y0 + 1_000 * MINE);
    let before = c.s.clone();
    let effects = c.run(u(2), swap(Asset::Mine, 1_000 * MINE, out + 1));
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: 0,
            mine_out: 0,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 0,
            unmet: 1,
        }]
    );
    assert_eq!(c.mine_of(u(2)), 3_750 * MINE);
    assert_eq!(c.embers_of(u(2)), 0);
    assert_eq!(c.s.pool, before.pool);
    assert_eq!(c.s.revenue, before.revenue);
    // With its least exactly what the batch gives, it is carried out.
    c.run(u(2), swap(Asset::Mine, 1_000 * MINE, out));
    assert_eq!(c.embers_of(u(2)), out);
}

#[test]
fn a_swap_left_out_does_not_move_the_price_for_the_others() {
    let mut c = market(0);
    let items = c.txs(&[
        // Asks for a whole Ember for 500 MINE: never.
        (u(2), swap(Asset::Mine, 500 * MINE, EMBER)),
        (u(3), swap(Asset::Mine, 1_000 * MINE, 0)),
    ]);
    let effects = c.block(items);
    let out = ratio(1_000 * MINE, X0, Y0 + 1_000 * MINE);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 1_000 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: out,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 1,
        }]
    );
    assert_eq!((c.mine_of(u(2)), c.embers_of(u(2))), (3_750 * MINE, 0));
    assert_eq!(c.embers_of(u(3)), out);
}

#[test]
fn the_fee_is_a_quarter_of_a_percent_of_what_is_sold_and_goes_to_the_days_revenue() {
    let mut c = market(25);
    let before = c.clone();
    let effects = c.run(u(2), swap(Asset::Mine, 400 * MINE, 0));
    let bought = ratio(399 * MINE, X0, Y0 + 399 * MINE);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 399 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: bought,
            fee_mine: MINE,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(c.s.revenue.mine_today, MINE);
    assert_eq!(
        (c.s.pool.embers, c.s.pool.mine),
        (X0 - bought, Y0 + 399 * MINE)
    );
    assert_eq!(c.embers_of(u(2)), bought);

    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let effects = c.run(u(2), swap(Asset::Ember, EMBER / 5, 0));
    let fee = EMBER / 2_000;
    let net = EMBER / 5 - fee;
    let paid = ratio(net, y, x + net);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: net,
            mine_out: paid,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: fee,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(c.s.revenue.embers_today, fee);
    assert_eq!(c.s.revenue.mine_today, MINE);
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (x + net, y - paid));
    assert_eq!(c.mine_of(u(2)), 3_350 * MINE + paid);
    assert!(product_did_not_fall(&before, &c));
}

#[test]
fn a_swap_of_nothing_or_of_more_than_is_held_is_refused() {
    let mut c = market(25);
    c.refuse_tx(u(2), swap(Asset::Mine, 0, 0), Refusal::ZeroAmount);
    c.refuse_tx(u(2), swap(Asset::Ember, 0, 0), Refusal::ZeroAmount);
    c.refuse_tx(
        u(2),
        swap(Asset::Mine, 3_750 * MINE + 1, 0),
        Refusal::Insufficient,
    );
    c.refuse_tx(u(2), swap(Asset::Ember, 1, 0), Refusal::Insufficient);
}

#[test]
fn the_treasury_cannot_swap_or_leave_a_swap_waiting() {
    let mut c = market(25);
    assert!(c.mine_of(treasury()) > 1_000 * MINE);
    c.refuse_tx(treasury(), swap(Asset::Mine, MINE, 0), Refusal::NotAllowed);
    c.refuse_tx(
        treasury(),
        wait(Asset::Mine, MINE, 1, false),
        Refusal::NotAllowed,
    );
}

// ---- The bank ----

#[test]
fn the_banks_first_trade_sells_a_calm_tenth_of_a_percent_of_the_pools_embers() {
    let mut c = Chain::settled();
    // It holds no MINE, so whatever the beacon's draw of direction, it sells Embers.
    let effects = c.land(beacon_with(0, 1, u128::MAX, 0));
    let fee = 100 * EMBER / 400;
    let net = 100 * EMBER - fee;
    let bought = ratio(net, Y0, X0 + net);
    assert_eq!(
        effects,
        vec![
            Effect::BankTraded {
                sell: Asset::Ember,
                amount: 100 * EMBER,
                busy: false,
            },
            Effect::BatchCleared {
                mine_in: 0,
                embers_in: net,
                mine_out: bought,
                embers_out: 0,
                fee_mine: 0,
                // It pays the fee like anyone.
                fee_embers: fee,
                cleared: 1,
                unmet: 0,
            },
        ]
    );
    assert_eq!((c.s.bank.embers, c.s.bank.mine), (19_900 * EMBER, bought));
    assert!(!c.s.bank.busy);
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (X0 + net, Y0 - bought));
    assert_eq!(c.s.revenue.embers_today, fee);
    // About 99,650 MINE.
    assert!(bought > 99_600 * MINE && bought < 99_700 * MINE);
}

#[test]
fn the_banks_mood_flips_when_the_beacons_first_byte_divides_by_eight_and_a_busy_trade_is_four_tenths_of_a_percent(
) {
    for (mood, busy) in [
        (0u8, true),
        (8, true),
        (248, true),
        (1, false),
        (7, false),
        (9, false),
    ] {
        let mut c = Chain::settled();
        let effects = c.land(beacon(0, mood));
        let amount = if busy { 400 * EMBER } else { 100 * EMBER };
        assert_eq!(
            effects[0],
            Effect::BankTraded {
                sell: Asset::Ember,
                amount,
                busy,
            },
            "first byte {mood}"
        );
        assert_eq!(c.s.bank.busy, busy);
        assert_eq!(c.s.bank.embers, 20_000 * EMBER - amount);
    }
}

/// The size of the bank's next trade, in Embers (GDD 9.5, the bank's lines 4 and 5): 0.1% of the
/// pool's Embers when calm and 0.4% when busy, and never more than 0.5% or 2% of what the bank
/// holds, counted in Embers at the pool's price.
fn bank_size(c: &Chain, busy: bool) -> Amount {
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let own = c.s.bank.embers + ratio(c.s.bank.mine, x, y);
    let (pool_bps, own_bps) = if busy { (40, 200) } else { (10, 50) };
    (x * pool_bps / 10_000).min(own * own_bps / 10_000)
}

#[test]
fn no_trade_of_the_bank_is_larger_than_a_share_of_what_the_bank_itself_holds() {
    // Line 5 of the bank's rule: with 1,000 Embers and no MINE, a calm trade is 0.5% of that and a
    // busy one 2%, though 0.1% and 0.4% of the pool's Embers would be 100 and 400.
    let mut p = settled();
    p.bank_embers = 1_000 * EMBER;
    let mut c = Chain::new(p.clone());
    let effects = c.land(beacon(0, 1));
    assert_eq!(
        the(&effects, |e| match e {
            Effect::BankTraded { amount, busy, .. } => Some((*amount, *busy)),
            _ => None,
        }),
        (5 * EMBER, false)
    );
    let mut c = Chain::new(p);
    let effects = c.land(beacon(0, 0));
    assert_eq!(
        the(&effects, |e| match e {
            Effect::BankTraded { amount, busy, .. } => Some((*amount, *busy)),
            _ => None,
        }),
        (20 * EMBER, true)
    );
}

#[test]
fn the_banks_mood_lasts_until_it_is_flipped_again() {
    let mut c = Chain::settled();
    c.land(beacon(0, 0));
    assert!(c.s.bank.busy);
    c.after(HOUR, vec![]);
    // Kept: still busy, 0.4% of what the pool holds now, and no more than 2% of what the bank holds.
    let size = bank_size(&c, true);
    assert!(size < c.s.pool.embers * 40 / 10_000);
    let effects = c.land(beacon(1, 3));
    assert_eq!(
        effects[0],
        Effect::BankTraded {
            sell: Asset::Ember,
            amount: size,
            busy: true,
        }
    );
    c.after(HOUR, vec![]);
    let size = bank_size(&c, false);
    let effects = c.land(beacon(2, 16));
    assert_eq!(
        effects[0],
        Effect::BankTraded {
            sell: Asset::Ember,
            amount: size,
            busy: false,
        }
    );
    assert!(!c.s.bank.busy);
}

#[test]
fn the_bank_trades_once_on_each_hours_beacon_and_never_on_one_from_the_future() {
    let mut c = Chain::settled();
    c.refuse_beacon(beacon(1, 1), Refusal::BadBeacon);
    c.refuse_beacon(beacon(u64::MAX, 1), Refusal::BadBeacon);
    c.land(beacon(0, 1));
    assert_eq!(c.s.bank.traded_epoch, 1);
    // The same hour's beacon again, in the same hour or a later one.
    c.refuse_beacon(beacon(0, 1), Refusal::BadBeacon);
    c.after(HOUR, vec![]);
    c.refuse_beacon(beacon(0, 1), Refusal::BadBeacon);
    c.refuse_beacon(beacon(2, 1), Refusal::BadBeacon);
    let effects = c.land(beacon(1, 1));
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::BankTraded { .. })),
        1
    );
    c.refuse_beacon(beacon(1, 1), Refusal::BadBeacon);
    assert_eq!(c.s.bank.traded_epoch, 2);
}

#[test]
fn the_bank_sells_embers_with_a_chance_equal_to_the_share_of_its_holdings_that_is_embers() {
    let mut c = Chain::settled();
    c.land(beacon(0, 1));
    c.after(HOUR, vec![]);
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let (bank_embers, bank_mine) = (c.s.bank.embers, c.s.bank.mine);
    // Its Embers at the pool's price, against its MINE: the draw falls among the first or the second.
    let worth = ratio(bank_embers, y, x);
    let size = bank_size(&c, false);

    // The last draw that falls on Embers.
    let mut sells_embers = c.clone();
    let effects = sells_embers.land(beacon_with(1, 1, worth - 1, 0));
    assert_eq!(
        effects[0],
        Effect::BankTraded {
            sell: Asset::Ember,
            amount: size,
            busy: false,
        }
    );
    assert_eq!(sells_embers.s.bank.embers, bank_embers - size);

    // The first that falls on MINE. A calm trade's worth of MINE is more than it has bought so
    // far, so it sells all it holds and no more.
    let effects = c.land(beacon_with(1, 1, worth, 0));
    assert!(ratio(size, y, x) > bank_mine);
    assert_eq!(
        effects[0],
        Effect::BankTraded {
            sell: Asset::Mine,
            amount: bank_mine,
            busy: false,
        }
    );
    let fee = bank_mine * 25 / 10_000;
    let net = bank_mine - fee;
    let bought = ratio(net, x, y + net);
    assert_eq!(
        effects[1],
        Effect::BatchCleared {
            mine_in: net,
            embers_in: 0,
            mine_out: 0,
            embers_out: bought,
            fee_mine: fee,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }
    );
    assert_eq!((c.s.bank.mine, c.s.bank.embers), (0, bank_embers + bought));
    // The draw wraps around the whole of its holdings.
    let mut again = Chain::settled();
    again.land(beacon(0, 1));
    again.after(HOUR, vec![]);
    let effects = again.land(beacon_with(1, 1, worth + bank_mine + worth - 1, 0));
    assert_eq!(
        effects[0],
        Effect::BankTraded {
            sell: Asset::Ember,
            amount: size,
            busy: false,
        }
    );
}

#[test]
fn the_banks_trade_clears_in_the_batch_at_the_same_price_as_everyones() {
    let mut c = market(0);
    let effects = c.at(
        c.s.time_ms,
        Some(beacon(c.s.epoch, 1)),
        vec![c.tx(u(2), swap(Asset::Mine, 1_000 * MINE, 0))],
    );
    let (x1, y1) = (X0 + 100 * EMBER, Y0 + 1_000 * MINE);
    let embers_out = ratio(1_000 * MINE, x1, y1);
    let mine_out = ratio(100 * EMBER, y1, x1);
    assert_eq!(
        effects[1],
        Effect::BatchCleared {
            mine_in: 1_000 * MINE,
            embers_in: 100 * EMBER,
            mine_out,
            embers_out,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 2,
            unmet: 0,
        }
    );
    assert_eq!(c.s.bank.mine, mine_out);
    assert_eq!(c.embers_of(u(2)), embers_out);
}

// ---- Waiting swaps ----

#[test]
fn a_waiting_swap_holds_its_funds_and_cancelling_returns_them() {
    let mut c = market(0);
    let effects = c.run(u(2), wait(Asset::Mine, 1_000 * MINE, 2 * EMBER, false));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(2)), 2_750 * MINE);
    assert_eq!(
        c.s.waiting[&u(2)],
        Waiting {
            sell: Asset::Mine,
            amount: 1_000 * MINE,
            min_out: 2 * EMBER,
            then_stake: false,
            // It will pay at most 500 MINE for an Ember.
            price_key: 500 * MINE,
        }
    );
    // The price is 1,000: it waits, block after block.
    assert_eq!(c.after(MINUTE, vec![]), vec![]);
    let effects = c.run(u(2), TxBody::CancelWaiting);
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(2)), 3_750 * MINE);
    assert!(c.s.waiting.is_empty());
    assert!(c.s.waiting_sell_mine.is_empty() && c.s.waiting_sell_embers.is_empty());
}

#[test]
fn an_account_has_one_waiting_swap_and_cancels_only_one_it_has() {
    let mut c = market(0);
    c.refuse_tx(u(2), TxBody::CancelWaiting, Refusal::WaitingState);
    c.run(u(2), wait(Asset::Mine, 1_000 * MINE, 2 * EMBER, false));
    c.refuse_tx(
        u(2),
        wait(Asset::Mine, 10 * MINE, EMBER, false),
        Refusal::WaitingState,
    );
    assert_eq!(c.mine_of(u(2)), 2_750 * MINE);
    c.run(u(2), TxBody::CancelWaiting);
    c.refuse_tx(u(2), TxBody::CancelWaiting, Refusal::WaitingState);
}

#[test]
fn a_waiting_swap_must_name_an_amount_and_a_least_and_be_covered() {
    let mut c = market(0);
    c.refuse_tx(
        u(2),
        wait(Asset::Mine, 0, EMBER, false),
        Refusal::ZeroAmount,
    );
    c.refuse_tx(u(2), wait(Asset::Mine, MINE, 0, false), Refusal::ZeroAmount);
    c.refuse_tx(
        u(2),
        wait(Asset::Mine, 3_750 * MINE + 1, EMBER, false),
        Refusal::Insufficient,
    );
    c.refuse_tx(
        u(2),
        wait(Asset::Ember, 1, MINE, false),
        Refusal::Insufficient,
    );
    assert!(c.s.waiting.is_empty());
}

#[test]
fn a_waiting_sale_of_embers_is_made_once_the_price_has_risen_to_its_level() {
    let mut c = market(0);
    c.run(u(2), swap(Asset::Mine, 2_000 * MINE, 0));
    // One Ember for at least 1,000.2 MINE; the price stands near 1,000.04.
    let least = 10_002 * MINE / 10;
    c.run(u(2), wait(Asset::Ember, EMBER, least, false));
    assert_eq!(c.s.waiting[&u(2)].price_key, least);
    let (mine_2, embers_2) = (c.mine_of(u(2)), c.embers_of(u(2)));
    // A purchase of 14,000 MINE lifts the price to about 1,000.32. The waiting sale was not in
    // that block's batch: it joins when a block begins with the price at its level.
    let effects = c.run(u(1), swap(Asset::Mine, 14_000 * MINE, 0));
    assert_eq!(
        batch_cleared(&effects),
        Effect::BatchCleared {
            mine_in: 14_000 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: c.embers_of(u(1)),
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }
    );
    assert!(c.s.waiting.contains_key(&u(2)));
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let effects = c.block(vec![]);
    let paid = ratio(EMBER, y, x + EMBER);
    assert!(paid >= least);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 0,
            embers_in: EMBER,
            mine_out: paid,
            embers_out: 0,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!(
        (c.mine_of(u(2)), c.embers_of(u(2))),
        (mine_2 + paid, embers_2)
    );
    assert!(c.s.waiting.is_empty() && c.s.waiting_sell_embers.is_empty());
    // It is made once.
    assert_eq!(c.block(vec![]), vec![]);
}

#[test]
fn a_waiting_purchase_of_embers_is_made_once_the_price_has_fallen_to_its_level() {
    let mut c = market(0);
    // 1,000 MINE for at least 1.003 Embers: at most about 997 MINE an Ember.
    let least = 1_003 * EMBER / 1_000;
    c.run(u(2), wait(Asset::Mine, 1_000 * MINE, least, false));
    // A busy trade of the bank sells 400 Embers and takes the price to about 992.
    let effects = c.land(beacon(c.s.epoch, 0));
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::BankTraded { .. })),
        1
    );
    assert!(c.s.waiting.contains_key(&u(2)));
    let (x, y) = (c.s.pool.embers, c.s.pool.mine);
    let effects = c.block(vec![]);
    let bought = ratio(1_000 * MINE, x, y + 1_000 * MINE);
    assert!(bought >= least);
    assert_eq!(
        effects,
        vec![Effect::BatchCleared {
            mine_in: 1_000 * MINE,
            embers_in: 0,
            mine_out: 0,
            embers_out: bought,
            fee_mine: 0,
            fee_embers: 0,
            cleared: 1,
            unmet: 0,
        }]
    );
    assert_eq!((c.mine_of(u(2)), c.embers_of(u(2))), (2_750 * MINE, bought));
    assert!(c.s.waiting.is_empty() && c.s.waiting_sell_mine.is_empty());
}

// ---- The announcement ----

fn announce(epoch: u64) -> Item {
    Item::Chain(ChainInput::AnnounceBigBang { epoch })
}

#[test]
fn an_announced_big_bang_runs_the_last_batch_at_its_epoch_and_opens_the_window_before_it() {
    let mut c = market(25);
    // Day 180, the earliest the design allows.
    let effects = c.ok(vec![announce(4_320)]);
    assert_eq!(effects, vec![]);
    assert_eq!(c.s.ending.announced, 4_321);
    assert_eq!(c.s.ending_epoch(), 4_320);
    assert!(!c.s.in_window());
    c.goto(149, 23, vec![]);
    assert!(!c.s.in_window());
    c.goto(150, 0, vec![]);
    assert!(c.s.in_window());
    let effects = c.goto(179, 23, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::LastBatch { .. })),
        0
    );
    assert!(!c.s.ending.done);
    let effects = c.goto(180, 0, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::LastBatch { .. })),
        1
    );
    assert!(c.s.ending.done);
    assert_eq!(c.s.ending.crossing_day, 180);
}

#[test]
fn an_announcement_too_early_too_late_too_short_of_notice_or_not_the_first_is_refused() {
    let mut c = market(25);
    // Before day 180.
    c.refuse_item(announce(4_319), Refusal::BadAnnouncement);
    c.refuse_item(announce(0), Refusal::BadAnnouncement);
    // At or after the backstop.
    c.refuse_item(announce(35_040), Refusal::BadAnnouncement);
    c.refuse_item(announce(u64::MAX), Refusal::BadAnnouncement);
    assert_eq!(c.s.ending.announced, 0);
    // Less than thirty days ahead.
    c.goto(170, 0, vec![]);
    assert_eq!(c.s.epoch, 4_080);
    c.refuse_item(announce(4_799), Refusal::BadAnnouncement);
    c.ok(vec![announce(4_800)]);
    // Not the first.
    c.refuse_item(announce(5_000), Refusal::BadAnnouncement);
    assert_eq!(c.s.ending_epoch(), 4_800);
    // Nor after the end.
    c.goto(200, 0, vec![]);
    assert!(c.s.ending.done);
    c.refuse_item(announce(10_000), Refusal::BadAnnouncement);
}

// ---- The last batch ----

/// Accounts 1 to 3 hold Embers (account 3's in a waiting sale), account 4 has MINE in a waiting
/// purchase, and the bank has traded once, at the last hour before the backstop.
fn before_the_end() -> Chain {
    let mut c = market(25);
    c.run(u(1), swap(Asset::Mine, 1_000 * MINE, 0));
    c.run(u(2), swap(Asset::Mine, 500 * MINE, 0));
    c.run(u(3), swap(Asset::Mine, 100 * MINE, 0));
    let held = c.embers_of(u(3));
    c.run(u(3), wait(Asset::Ember, held, 1_000_000 * MINE, false));
    c.run(u(4), wait(Asset::Mine, 100 * MINE, EMBER, false));
    c.land(beacon(c.s.epoch, 1));
    assert!(c.s.bank.mine > 0 && c.s.revenue.embers_today > 0);
    let effects = c.goto(1_459, 23, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::LastBatch { .. })),
        0
    );
    assert!(!c.s.ending.done);
    c
}

#[test]
fn at_the_backstop_every_ember_still_held_is_sold_at_one_price_and_no_ember_exists_after() {
    let mut c = before_the_end();
    let before = c.s.clone();
    let (x, y) = (before.pool.embers, before.pool.mine);
    let held = [
        c.embers_of(u(1)),
        c.embers_of(u(2)),
        before.waiting[&u(3)].amount,
    ];
    let all: Amount = held.iter().sum();
    // Each holder's part of y * H / (x + H), rounded down.
    let paid = held.map(|h| ratio(h, y, x + all));
    let total: Amount = paid.iter().sum();
    let together = ratio(all, y, x + all);
    assert!(total <= together && together - total < 3);

    let effects = c.goto(1_460, 0, vec![]);
    let last = the(&effects, |e| {
        matches!(e, Effect::LastBatch { .. }).then(|| e.clone())
    });
    assert_eq!(
        last,
        Effect::LastBatch {
            embers_sold: all,
            mine_paid: total,
            // Every one of the 200,000: held, the pool's, the bank's, the unpaid, and fees not yet paid.
            embers_destroyed: 200_000 * EMBER,
            liquidity: y - total + before.bank.mine,
        }
    );
    assert_eq!(
        all + x
            + before.bank.embers
            + before.incentives
            + before.revenue.embers_today
            + before.revenue.embers_closed,
        200_000 * EMBER
    );
    for (n, paid) in [(1, paid[0]), (2, paid[1]), (3, paid[2])] {
        assert_eq!(c.mine_of(u(n)), before.accounts[&u(n)].mine + paid);
        assert_eq!(c.embers_of(u(n)), 0);
    }
    // A waiting purchase is cancelled with its MINE returned.
    assert_eq!(c.mine_of(u(4)), 3_750 * MINE);
    assert!(c.s.waiting.is_empty());
    assert!(c.s.waiting_sell_embers.is_empty() && c.s.waiting_sell_mine.is_empty());
    // No Ember exists; the pool's MINE and the bank's are the protocol's liquidity.
    assert_eq!(total_embers(&c.s), 0);
    assert_eq!(c.s.supply.embers_destroyed, 200_000 * EMBER);
    assert_eq!((c.s.pool.embers, c.s.pool.mine), (0, 0));
    assert_eq!((c.s.bank.embers, c.s.bank.mine), (0, 0));
    assert_eq!(c.s.incentives, 0);
    assert_eq!(
        (c.s.revenue.embers_today, c.s.revenue.embers_closed),
        (0, 0)
    );
    assert_eq!(c.rule(RuleAccount::Liquidity), y - total + before.bank.mine);
    assert!(c.s.ending.done);
    assert_eq!(c.s.ending.crossing_day, 1_460);
    // It runs once.
    let effects = c.after(HOUR, vec![]);
    assert_eq!(
        count(&effects, |e| matches!(e, Effect::LastBatch { .. })),
        0
    );
}

#[test]
fn after_the_last_batch_swaps_waiting_swaps_and_ember_transfers_are_refused() {
    let mut c = before_the_end();
    c.goto(1_460, 0, vec![]);
    c.refuse_tx(u(1), swap(Asset::Mine, MINE, 0), Refusal::EmberEnded);
    c.refuse_tx(u(1), swap(Asset::Ember, 1, 0), Refusal::EmberEnded);
    c.refuse_tx(u(1), wait(Asset::Mine, MINE, 1, false), Refusal::EmberEnded);
    c.refuse_tx(u(1), send_embers(u(2), 1), Refusal::EmberEnded);
    c.refuse_tx(u(4), TxBody::CancelWaiting, Refusal::WaitingState);
    // MINE moves as before.
    c.run(u(1), transfer(u(2), MINE));
    // The hour's beacon is still taken, and the bank, which no longer exists, does not trade.
    let liquidity = c.rule(RuleAccount::Liquidity);
    let effects = c.land(beacon(c.s.epoch, 0));
    assert_eq!(effects, vec![]);
    assert_eq!(c.rule(RuleAccount::Liquidity), liquidity);
    c.refuse_beacon(beacon(c.s.epoch, 0), Refusal::BadBeacon);
}

#[test]
fn with_no_ember_held_the_last_batch_pays_nothing_and_the_whole_pool_becomes_liquidity() {
    let mut c = Chain::settled();
    let effects = c.goto(1_460, 0, vec![]);
    assert_eq!(
        effects,
        vec![Effect::LastBatch {
            embers_sold: 0,
            mine_paid: 0,
            embers_destroyed: 200_000 * EMBER,
            liquidity: Y0,
        }]
    );
    assert_eq!(c.rule(RuleAccount::Liquidity), Y0);
    assert_eq!(total_embers(&c.s), 0);
}
