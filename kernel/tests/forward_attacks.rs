//! The forward attacked on its own market (`docs/build/FORWARD-BUILD.md`, section 6): what each
//! attack costs and gains, in figures the kernel's own arithmetic gives. Each test asserts the
//! bound the document states and prints the figures it quotes (`cargo test -- --nocapture`).
//!
//! The pool is the first block's unless a test says otherwise: a million MINE of sets, the price
//! at twice the floor, a fee of 0.25%.

use mine_kernel::forward::{self, buy_pay, close, open, price_of, sell_pay, SCALE};
use mine_kernel::{Amount, Side, MINE};

const FLOOR: Amount = 500_000_000;
const SET: Amount = 2_000_000_000_000;
const POOL: Amount = 500_000_000_000;
const FEE: u32 = 25;

/// A pool, with what an attacker needs of it.
#[derive(Clone, Copy)]
struct Pool {
    buy: Amount,
    sell: Amount,
}

impl Pool {
    fn first() -> Pool {
        Pool {
            buy: POOL,
            sell: POOL,
        }
    }

    fn deep(times: Amount) -> Pool {
        Pool {
            buy: POOL * times,
            sell: POOL * times,
        }
    }

    fn price(&self) -> Amount {
        price_of(FLOOR, self.buy, self.sell)
    }

    /// Opens a position; returns the shares and what was paid, fee included.
    fn open(&mut self, side: Side, offer: Amount) -> (Amount, Amount) {
        let o = open(self.buy, self.sell, SET, side, offer, FEE).expect("the offer opens");
        (self.buy, self.sell) = (o.pool_buy, o.pool_sell);
        (o.shares, o.cost + o.fee)
    }

    /// Closes shares; returns what comes back, fee taken.
    fn close(&mut self, side: Side, shares: Amount) -> Amount {
        let c = close(self.buy, self.sell, SET, side, shares, FEE).expect("the shares close");
        (self.buy, self.sell) = (c.pool_buy, c.pool_sell);
        c.gross - c.fee
    }
}

fn mine(units: Amount) -> f64 {
    units as f64 / MINE as f64
}

/// A sandwich inside one block, by the proposer, who orders the block's transactions: it buys
/// before a buyer whose transaction says the least it will accept, lets the buyer pay the
/// higher price, and closes. Returns the proposer's best result over the sizes it could use,
/// with that size and what the victim lost against a block with no proposer in it.
fn sandwich(pool: Pool, victim: Amount, tolerance_bps: Amount) -> (i128, Amount, Amount) {
    let quoted = {
        let mut alone = pool;
        alone.open(Side::Buy, victim).0
    };
    let least = quoted * (10_000 - tolerance_bps) / 10_000;
    // The most the proposer can put in front and still have the victim's trade pass.
    let (mut low, mut high) = (0u128, 400_000_000 * MINE);
    while high - low > MINE / 100 {
        let mid = low + (high - low) / 2;
        let mut p = pool;
        p.open(Side::Buy, mid.max(2 * SET));
        if p.open(Side::Buy, victim).0 >= least {
            low = mid;
        } else {
            high = mid;
        }
    }
    let most = low;
    let mut best = (i128::MIN, 0, 0);
    // The proposer's result is not monotone in its size: it scans.
    for step in 1..=200u128 {
        let front = most * step / 200;
        if front < 2 * SET {
            continue;
        }
        let mut p = pool;
        let (shares, paid) = p.open(Side::Buy, front);
        let (got, _) = p.open(Side::Buy, victim);
        let back = p.close(Side::Buy, shares);
        let result = back as i128 - paid as i128;
        if result > best.0 {
            // What the victim lost: the shares it did not get, at what a share cost it.
            let lost = (quoted - got) * victim / quoted;
            best = (result, front, lost);
        }
    }
    best
}

#[test]
fn a_sandwich_gains_only_from_a_large_trade_and_never_more_than_the_tolerance_the_victim_gave() {
    println!("sandwich: victim's buy, tolerance, proposer's best size, its result, the victim's loss (MINE)");
    for tolerance in [100u128, 50, 10] {
        for victim in [100u128, 1_000, 5_000, 20_000, 100_000] {
            let (result, front, lost) = sandwich(Pool::first(), victim * MINE, tolerance);
            println!(
                "  {victim:>7} {:>5.2}% {:>10.1} {:>+10.2} {:>9.2}",
                tolerance as f64 / 100.0,
                mine(front),
                result as f64 / MINE as f64,
                mine(lost)
            );
            // Whatever the size: the victim never loses more than the tolerance it signed, and
            // the proposer never gains more than the victim loses (the rest is its two fees).
            assert!(lost <= victim * MINE * tolerance / 10_000 + MINE / 100);
            assert!(result <= lost as i128);
            // A trade of a thousand MINE or less, a thousandth of the pool, cannot be
            // sandwiched at a gain at a tolerance of 1%: the proposer's two fees are more.
            if victim <= 1_000 {
                assert!(result < 0, "{victim} {tolerance} {result}");
            }
        }
    }
    // A large trade can, for nearly all of its tolerance: 100,000 MINE at 1% hands the
    // proposer 984 of the 1,000 MINE the victim allowed, and at a tenth of a percent 98 of 100.
    // What decides it is the victim's own move of the price against the two fees: a trade
    // over about half a percent of the pool's MINE can be sandwiched, whatever its tolerance.
    let (result, _, lost) = sandwich(Pool::first(), 100_000 * MINE, 100);
    assert!(result > 950 * MINE as i128 && (lost as i128) < 1_000 * MINE as i128 + 1);
    let (result, _, _) = sandwich(Pool::first(), 100_000 * MINE, 10);
    assert!(
        result > 90 * MINE as i128 && result < 100 * MINE as i128,
        "{result}"
    );
    let (result, _, _) = sandwich(Pool::first(), 5_000 * MINE, 100);
    assert!(result < 0, "{result}");
}

/// Someone who knows which way the bank will trade buys in an earlier block and closes in a
/// later one. Returns its result if the bank then buys and if it sells, for a size.
fn before_the_bank(pool: Pool, bank_mine: Amount, front: Amount) -> (i128, i128) {
    let run = |side: Side| {
        let mut p = pool;
        let (shares, paid) = p.open(Side::Buy, front);
        p.open(side, bank_mine);
        p.close(Side::Buy, shares) as i128 - paid as i128
    };
    (run(Side::Buy), run(Side::Sell))
}

#[test]
fn the_banks_trade_cannot_be_led_inside_its_block_and_leading_it_from_before_pays_only_when_its_side_is_known(
) {
    // The kernel carries the bank's trade out at the head of its block, before any of the
    // block's transactions, on the pool as the block before left it: a proposer cannot put a
    // transaction in front of it. What is left is to take a position in an earlier block.
    let pool = Pool::first();
    let (calm, busy) = (2_005 * MINE, 8_020 * MINE);
    let best = |bank: Amount, chance_bps: i128| {
        let mut best = (i128::MIN, 0);
        for step in 1..=160u128 {
            let front = 2_500 * MINE * step;
            let (right, wrong) = before_the_bank(pool, bank, front);
            let expected = (right * chance_bps + wrong * (10_000 - chance_bps)) / 10_000;
            if expected > best.0 {
                best = (expected, front);
            }
        }
        best
    };
    println!(
        "leading the bank from an earlier block: the best expected result and its size (MINE)"
    );
    for (name, bank) in [("calm", calm), ("busy", busy)] {
        for (case, chance) in [
            ("side known", 10_000),
            ("nine in ten", 9_000),
            ("even", 5_000),
        ] {
            let (result, front) = best(bank, chance);
            println!(
                "  {name}, {case:>11}: {:>+9.2} at {:>8.0}",
                result as f64 / MINE as f64,
                mine(front)
            );
        }
    }
    // A calm trade moves the price 0.2% and a round trip costs 0.5% in fees: leading it loses
    // even with its side known.
    assert!(best(calm, 10_000).0 < 0);
    // A busy trade moves it 0.8%. With its side known, leading it pays: 220 MINE at best, with
    // a position of 167,500 MINE held across the bank's block. This is why
    // the bank's draw is the block's own (`forward::clock`) and never a value a transaction
    // lands: its side is then known to nobody while an earlier block can still be built.
    let known = best(busy, 10_000);
    assert!(
        known.0 > 200 * MINE as i128 && known.0 < 240 * MINE as i128,
        "{}",
        known.0
    );
    // With the side even, as it is when the bank holds nothing, leading it loses the fees.
    assert!(best(busy, 5_000).0 < 0);
    // What stays public is the bank's lean: nine in ten at its most, when its net position is
    // a fifth of what it holds. Then leading a busy trade still pays: 45 MINE at best, a trade.
    let leaned = best(busy, 9_000);
    assert!(
        leaned.0 > 30 * MINE as i128 && leaned.0 < 60 * MINE as i128,
        "{}",
        leaned.0
    );
}

/// One day's wash: buy the price up and close it back down, ending with no position. Returns the
/// day's price as the integer rule makes it, and what the round trip cost.
fn wash_day(pool: Pool, size: Amount) -> (Amount, Amount) {
    let mut p = pool;
    let o = open(p.buy, p.sell, SET, Side::Buy, size, FEE).unwrap();
    (p.buy, p.sell) = (o.pool_buy, o.pool_sell);
    let c = close(p.buy, p.sell, SET, Side::Buy, o.shares, FEE).unwrap();
    // The day's two sums: both legs are Buy shares, each at its sets less what it cost.
    let units = 2 * o.shares;
    let notional = (o.shares * SET - o.cost) + (o.shares * SET - c.gross);
    let price = forward::day_price(units, notional).unwrap();
    (price, o.cost + o.fee - (c.gross - c.fee))
}

#[test]
fn washing_a_days_price_costs_its_fees_and_moves_the_settlement_by_a_thirtieth() {
    println!("wash, one day: MINE traded each way, the day's price over the pool's, what it cost, per point of S");
    let pool = Pool::first();
    let start = pool.price();
    for size in [10_000u128, 95_000, 400_000, 1_650_000] {
        let (price, cost) = wash_day(pool, size * MINE);
        let lift_bps = (price - start) * 10_000 / start;
        println!(
            "  {size:>9} {:>7.2}% {:>10.1} {:>10.1}",
            lift_bps as f64 / 100.0,
            mine(cost),
            mine(cost) / (lift_bps as f64 / 100.0 / 30.0)
        );
        // It costs both fees: half a percent of what was traded, to within a hundredth.
        let fees = size * MINE / 200;
        assert!(cost >= fees * 99 / 100 && cost <= fees * 101 / 100 + SET);
        // The day's price is the volume-weighted average of the round trip: about half the way
        // to the price it reached, never the price it reached.
        let mut top = pool;
        top.open(Side::Buy, size * MINE);
        assert!(price > start && price < top.price());
    }
    // 95,000 MINE each way moves the pool 10% and the day's price 4.7%: 474 MINE in fees for a
    // sixth of a percent of S. A point of S costs about 3,000 MINE of fees in a pool of a
    // million, whatever the size; all thirty days washed 4.7% up is about 14,000.
    let (price, cost) = wash_day(pool, 95_000 * MINE);
    assert!((45..=50).contains(&((price - start) * 1_000 / start)));
    assert!(cost > 470 * MINE && cost < 480 * MINE);
    // And a deeper pool asks for more in proportion: at the last thirty days' two million, twice.
    let (deep, deep_cost) = wash_day(Pool::deep(2), 190_000 * MINE);
    assert!(deep.abs_diff(price) < 1_000 && deep_cost > 2 * cost - MINE);
}

#[test]
fn a_wash_never_returns_more_than_it_put_in_whatever_the_size_or_the_side() {
    for pool in [
        Pool::first(),
        Pool {
            buy: POOL / 3,
            sell: POOL * 2,
        },
        Pool { buy: 7, sell: 11 },
    ] {
        for side in [Side::Buy, Side::Sell] {
            for size in [2 * SET, MINE, 1_000 * MINE, 30_000_000 * MINE] {
                let Some(o) = open(pool.buy, pool.sell, SET, side, size, FEE) else {
                    continue;
                };
                let c = close(o.pool_buy, o.pool_sell, SET, side, o.shares, FEE).unwrap();
                // Before any fee: no more sets come back than went in.
                assert!(c.gross <= o.cost);
                assert!(c.pool_buy * c.pool_sell >= pool.buy * pool.sell);
            }
        }
    }
}

#[test]
fn the_last_day_can_be_bought_up_to_the_mean_and_what_that_takes_from_the_maker_is_bounded() {
    // The 29 days before stood at 0.0012; on the last day the pool shows 0.0010. A Buy share
    // costs its set less 1/K at the pool's price and is paid its set less 1/S: whoever buys in
    // the last block is paid the difference, until the pool shows what S will be.
    let pool = Pool::deep(2);
    let before = 1_200_000_000u128;
    let mut best = (i128::MIN, 0u128, 0u128);
    for step in 1..=300u128 {
        let size = 2_000 * MINE * step;
        let o = open(pool.buy, pool.sell, SET, Side::Buy, size, FEE).unwrap();
        // The last day's price is this one trade's; S is the mean of thirty.
        let day = forward::day_price(o.shares, o.shares * SET - o.cost).unwrap();
        let s = (29 * before + day) / 30;
        let paid = buy_pay(o.shares, SET, FLOOR, s);
        let result = paid as i128 - (o.cost + o.fee) as i128;
        if result > best.0 {
            best = (result, size, s);
        }
    }
    let (result, size, s) = best;
    println!(
        "last block: {:.0} MINE bought, S {:.7}, gain {:.0} MINE ({:.1}% of what was posted)",
        mine(size),
        s as f64 / 1e12,
        result as f64 / MINE as f64,
        result as f64 * 100.0 / size as f64
    );
    // It gains, and what it gains is the maker's: bounded by what the pool gives on the way
    // from the price it showed to the mean, a few percent of the pool's two million.
    assert!(result > 0);
    assert!(result < 80_000 * MINE as i128, "{result}");
    // With the pool already at the mean there is nothing to take: the same buyer loses its fee.
    let mut level = Pool::deep(2);
    level.open(Side::Buy, 190_000 * MINE);
    let at = level.price();
    let o = open(level.buy, level.sell, SET, Side::Buy, 1_000 * MINE, FEE).unwrap();
    let paid = buy_pay(o.shares, SET, FLOOR, at);
    assert!(paid < o.cost + o.fee);
    // A seller in the last block is the mirror: it gains only where the pool shows more than S.
    let o = open(pool.buy, pool.sell, SET, Side::Sell, 1_000 * MINE, FEE).unwrap();
    assert!(sell_pay(o.shares, SET, FLOOR, before) < o.cost + o.fee);
    let _ = SCALE;
}

#[test]
fn a_held_push_is_a_position_and_its_cost_is_the_pools_spread() {
    // GDD 9.5, "What moving the mean costs": the MINE that holds the price 10% up, with nobody
    // against it, settles on the price it made. The design gives 95,445 MINE for a pool of a
    // million and a result of +3,902.
    let mut p = Pool::first();
    let start = p.price();
    let (mut low, mut high) = (0u128, 400_000 * MINE);
    while high - low > MINE {
        let mid = low + (high - low) / 2;
        let mut q = Pool::first();
        q.open(Side::Buy, mid);
        if q.price() * 10 >= start * 11 {
            high = mid;
        } else {
            low = mid;
        }
    }
    let (shares, paid) = p.open(Side::Buy, high);
    let settled = buy_pay(shares, SET, FLOOR, p.price());
    let result = settled as i128 - paid as i128;
    println!(
        "held push of 10%: {:.0} MINE posted, result {:+.0} MINE",
        mine(paid),
        result as f64 / MINE as f64
    );
    // The design's figures, to within the fee's rounding.
    assert!(paid > 95_000 * MINE && paid < 96_000 * MINE);
    assert!(result > 3_800 * MINE as i128 && result < 4_000 * MINE as i128);
}

#[test]
fn buying_a_step_of_the_floor_takes_a_push_of_half_held_for_two_windows() {
    // The floor steps when the mean of thirty daily prices has stood at three floors at thirty
    // daily closes, one after another (decision 124). From a price of two floors that is the
    // price held half as high again for thirty days to bring the mean there, and thirty more
    // while it stands: 59 days, where one window sufficed before.
    let start = Pool::first().price();
    let (mut low, mut high) = (0u128, 2_000_000 * MINE);
    while high - low > MINE {
        let mid = low + (high - low) / 2;
        let mut q = Pool::first();
        q.open(Side::Buy, mid);
        if q.price() * 2 >= start * 3 {
            high = mid;
        } else {
            low = mid;
        }
    }
    let mut p = Pool::first();
    let (shares, paid) = p.open(Side::Buy, high);
    // If the price then falls back to where it began, what the push is left with: the MINE
    // between the floors the step paid it, and its smaller sets at the old price.
    let floor_after = p.price() / 2;
    let set_after = forward::set_of(floor_after);
    let stepped = shares * (SET - set_after);
    let back = stepped + buy_pay(shares, set_after, floor_after, start);
    println!(
        "buying a step: {:.0} MINE posted and held 59 days; if the price falls back it keeps {:.0} MINE, a loss of {:.0}%",
        mine(paid),
        mine(back),
        (paid - back) as f64 * 100.0 / paid as f64
    );
    // 415,000 MINE in a pool of a million, held twice as long as before; and if the price
    // returns to where it began, 15% of it is lost.
    assert!(
        paid > 400_000 * MINE && paid < 430_000 * MINE,
        "{}",
        mine(paid)
    );
    assert!(back < paid && (13..=17).contains(&((paid - back) * 100 / paid)));
}
