//! The forward on MINE's launch price (GDD 9.5; `docs/build/FORWARD-BUILD.md`): one rule a test.
//!
//! Every block here goes through `Chain::apply`, which runs `invariants::check_block`: supply,
//! the pot against the sets outstanding, one Buy and one Sell share a set, and the pool's product.
//! The figures written out as literals were computed apart from the kernel, in exact integers
//! (`docs/build/forward/ref.py`), and by GDD 9.5's own worked table.

mod common;

use common::*;
use mine_kernel::forward::{self, buy_pay, sell_pay, SCALE};
use mine_kernel::invariants::total_mine;
use mine_kernel::{
    AccountId, Amount, Effect, Params, Refusal, RuleAccount, Side, State, TxBody, MINE,
};

const M: Amount = 1_000_000 * MINE;
/// The opening floor: 0.0005 USDC a MINE.
const FLOOR: Amount = 500_000_000;
/// A set at the opening floor: 2 * 10^12 units of MINE for 10^-9 USDC, 2,000 MINE for one USDC.
const SET: Amount = 2_000_000_000_000;
/// The first pool: 350,000 MINE of sets, each side (`depth_least / SET`).
const POOL: Amount = 175_000_000_000;
const INIT_POOL_MINE: Amount = 350_000 * MINE;

/// The forward as settled, on the real clock: a UTC day, one contract to the Big Bang.
fn real() -> Params {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.pool_top_bps = 0;
    // Forward reference-table tests (`docs/build/forward/ref.py`) test exact 100% maker fee
    // retention and solo-mined 250 MINE funding; V2 50% forward fee burn is tested in
    // `rules_economy_v2.rs`.
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.fee_burn_bps = 0;
    p.fee_router_enabled = false;
    p.forward.daily_clamp_bps = 0;
    p.forward.use_median_fixing = false;
    p.forward.position_bps = 0;
    p.forward.open_cap_bps = 0;
    p.forward.trade_cap_bps = 0;
    p.forward.cap_gross_payout_at_twice_margin = false;
    // The bank every ten blocks, so that a test reaches its block without eighteen thousand.
    p.forward.bank_blocks = 10;
    p
}

/// A staged launch for tests: a day of an hour, a contract of 35 days that settles on its last
/// 30. A block of these tests carries no draw unless it says so, and the bank trades only on one.
fn staged() -> Params {
    let mut p = real();
    p.forward.day_ms = HOUR;
    p.forward.life_days = 35;
    p
}

/// Accounts 1 to 8 with 250 MINE each of ordinary MINE; `rich` gives 1 to 4 a million each.
fn chain(params: Params, rich: bool) -> Chain {
    let mut c = Chain::new(params);
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    if rich {
        // By hand, out of the investors' rule-bound bucket, so that no sum changes.
        for n in 1..=4 {
            c.s.rule[RuleAccount::Investors.index()] -= M;
            c.s.accounts.get_mut(&u(n)).unwrap().mine += M;
        }
    }
    c
}

/// Fills the mining schedule's cap less what this chain has already issued of it, and parks the
/// matching treasury credit in held back: the supply then reads as D-304's public share fully
/// issued, 150 million MINE mined and as much credited, with investors and team vested in lockstep.
fn fill_mined(c: &mut Chain) {
    let cap = c.s.params.effective_mined_cap();
    let counted = c.s.supply.mined + c.s.supply.unchecked + c.s.supply.owed + c.s.mining.pending;
    let room = cap.saturating_sub(counted);
    c.s.supply.mined += room;
    let credited = if c.s.params.treasury_equal_credit {
        let credit_room = c.s.params.mined_cap - c.s.params.faucet_reserve;
        let d = c.s.supply.mined.min(credit_room) - c.s.supply.treasury_credit;
        c.s.supply.treasury_credit += d;
        d
    } else {
        0
    };
    c.s.rule[RuleAccount::HeldBack.index()] += room + credited;
    if cap > 0 {
        for (total, locked, vested) in [
            (
                c.s.params.investors_mine,
                RuleAccount::Investors,
                RuleAccount::InvestorsVested,
            ),
            (
                c.s.params.team_mine,
                RuleAccount::Team,
                RuleAccount::TeamVested,
            ),
        ] {
            let target = mine_kernel::num::mul_div(total, c.s.supply.mined, cap);
            let counter = if vested == RuleAccount::InvestorsVested {
                &mut c.s.investors_vested_total
            } else {
                &mut c.s.team_vested_total
            };
            let delta = target.saturating_sub(*counter);
            *counter = target;
            let moved = delta.min(c.s.rule[locked.index()]);
            c.s.rule[locked.index()] -= moved;
            c.s.rule[vested.index()] += moved;
        }
    }
}

fn open(side: Side, mine: Amount, least: Amount) -> TxBody {
    TxBody::FwdOpen { side, mine, least }
}

fn close(side: Side, shares: Amount, least: Amount) -> TxBody {
    TxBody::FwdClose {
        side,
        shares,
        least,
    }
}

fn shares_of(c: &Chain, who: AccountId) -> (Amount, Amount) {
    c.s.positions.get(&who).map_or((0, 0), |p| (p.buy, p.sell))
}

/// What an offer of MINE takes at the opening set, by the tests' own arithmetic: the fee is
/// 0.25% of the sets' MINE, on top of it, so the sets are what the offer covers with its fee.
/// Returns (the fee, the sets' MINE, the sets).
fn taken(offer: Amount) -> (Amount, Amount, Amount) {
    let sets = offer * 10_000 / 10_025 / SET;
    (sets * SET * 25 / 10_000, sets * SET, sets)
}

/// `a * b / d` rounded up, by the tests' own arithmetic.
fn ratio_up(a: u128, b: u128, d: u128) -> u128 {
    let floor = ratio(a, b, d);
    // Exact when the remainder is zero: checked by multiplying back in the small cases used here.
    if floor.checked_mul(d) == a.checked_mul(b) {
        floor
    } else {
        floor + 1
    }
}

/// Moves to the first block of the forward's day `day` (counted from genesis).
fn to_day(c: &mut Chain, day: u64) -> Vec<Effect> {
    let p = &c.s.params;
    let at = p.genesis_ms + day * p.forward.day_ms;
    c.at(at.max(c.s.time_ms), None, vec![])
}

// ---- The first block ----

#[test]
fn the_first_contract_opens_at_a_thousandth_of_a_dollar_with_its_floor_at_half() {
    let s = State::genesis(real()).unwrap();
    let f = &s.forward;
    assert_eq!((f.contract, f.open), (1, true));
    assert_eq!((f.floor, f.set), (FLOOR, SET));
    // 350,000 MINE of sets, both sides in the pool: the price is twice the floor.
    assert_eq!((f.pool_buy, f.pool_sell, f.sets), (POOL, POOL, POOL));
    assert_eq!((f.pot, f.pool_in), (INIT_POOL_MINE, INIT_POOL_MINE));
    assert_eq!(s.forward_price(), 1_000_000_000);
    // The implied valuation of a billion MINE at 0.001 USDC: a million dollars.
    assert_eq!(
        s.forward_price() * 1_000_000_000 / 1_000_000_000_000,
        1_000_000
    );
    // Passive NDF AMM bucket (10M under D-307): maker 7M, bank 1M, rewards 1M, 1M reserve.
    assert_eq!(
        (f.maker + f.pot, f.bank.mine, s.rewards),
        (7_000_000 * MINE, 1_000_000 * MINE, 1_000_000 * MINE)
    );
    assert_eq!(s.rule_balance(RuleAccount::MarketReserve), M);
    // Plus 25M PERP house, 0M spot AMM liquidity, 20M Graduation Treasury, 5M MM guard,
    // 0M Day-0 SPOT pools, 3M treasury, 2M bots, 35M EDGE house, 150M loss-claim, 300M
    // investors and 300M team: 850M + faucet reserve.
    assert_eq!(total_mine(&s), 850 * M + s.params.faucet_reserve);
    assert_eq!(s.rule_balance(RuleAccount::Liquidity), 0);
    assert_eq!(s.rule_balance(RuleAccount::GraduationTreasury), 80 * M);
    assert_eq!(s.rule_balance(RuleAccount::MarketMaker), 5 * M);
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), 3 * M);
    assert_eq!(s.rule_balance(RuleAccount::Bots), 2 * M);
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), 50 * M);
    assert_eq!(s.rule_balance(RuleAccount::Season1Points), 100 * M);
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300 * M);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300 * M);
}

#[test]
fn the_staged_launch_keeps_every_rule_and_compresses_only_the_clock() {
    let (real, staged) = (
        mine_kernel::ForwardParams::settled(),
        mine_kernel::ForwardParams::staged(),
    );
    // A day of ten minutes, a contract of three real days, the bank every twenty-fourth of a day.
    assert_eq!(staged.day_ms, 600_000);
    assert_eq!(staged.life_days * staged.day_ms, 3 * DAY);
    // At five blocks a second: 125 blocks are 25 seconds, and 18,000 an hour.
    assert_eq!(staged.bank_blocks * 200 * 24, staged.day_ms);
    assert_eq!(real.bank_blocks * 200, HOUR);
    assert_eq!(u64::from(staged.window_days) * staged.day_ms, 5 * HOUR);
    // And the real rule: a UTC day, one contract, the bank once an hour.
    assert_eq!((real.day_ms, real.life_days), (DAY, 0));
    assert_eq!(
        mine_kernel::ForwardParams {
            day_ms: real.day_ms,
            life_days: real.life_days,
            bank_blocks: real.bank_blocks,
            ..staged
        },
        real
    );
}

// ---- The contract, as GDD 9.5 works it ----

#[test]
fn a_share_is_paid_as_the_design_works_it_at_every_settlement_price() {
    // GDD 9.5, "Worked, at the opening": 1,000 MINE buys 1 USDC of notional on either side.
    let usdc = 1_000_000_000; // units of notional
    assert_eq!(usdc * SET, 2_000 * MINE);
    let rows: [(Amount, Amount, Amount); 5] = [
        // S, what 1,000 MINE of Buy becomes, what 1,000 MINE of Sell becomes.
        (500_000_000, 0, 2_000 * MINE),
        (
            750_000_000,
            666_666_666_666_666_666_666,
            1_333_333_333_333_333_333_333,
        ),
        (2_000_000_000, 1_500 * MINE, 500 * MINE),
        (10_000_000_000, 1_900 * MINE, 100 * MINE),
        (1_000_000_000_000, 1_999 * MINE, MINE),
    ];
    for (price, buy, sell) in rows {
        assert_eq!(buy_pay(usdc, SET, FLOOR, price), buy, "Buy at {price}");
        assert_eq!(sell_pay(usdc, SET, FLOOR, price), sell, "Sell at {price}");
    }
}

#[test]
fn a_positions_worst_loss_is_what_was_posted_at_any_settlement_price() {
    // Whatever the price, zero and the largest number among them: neither side is paid more
    // than its sets, the two together are paid their sets less at most one unit, and neither
    // is ever asked for anything.
    for floor in [1, FLOOR, 123_456_789, forward::FLOOR_MOST] {
        let set = forward::set_of(floor);
        for shares in [1, 7, 1_000_000_007, POOL, 400_000_000_000_000] {
            let all = shares * set;
            for price in [
                0,
                1,
                floor - 1,
                floor,
                floor + 1,
                2 * floor,
                3 * floor + 1,
                forward::PRICE_MOST,
                Amount::MAX,
            ] {
                let (buy, sell) = (
                    buy_pay(shares, set, floor, price),
                    sell_pay(shares, set, floor, price),
                );
                assert!(buy <= all && sell <= all);
                assert!(
                    buy + sell <= all && buy + sell + 1 >= all,
                    "{shares} {price}"
                );
                if price <= floor {
                    // At the floor or under it a Buy share is worth nothing, and no less.
                    assert!(buy <= shares, "under the floor a Buy share keeps only dust");
                    assert!(sell + shares >= all);
                }
            }
            // At a very large price a Sell share keeps almost nothing, and still nothing is owed.
            assert_eq!(sell_pay(shares, set, floor, Amount::MAX), 0);
            assert_eq!(buy_pay(shares, set, floor, Amount::MAX), all - 1);
        }
    }
}

// ---- Opening a position ----

#[test]
fn a_buy_mints_whole_sets_and_takes_buy_shares_from_them_and_from_the_pool() {
    let mut c = chain(real(), true);
    let alice = u(1);
    let (before, revenue, maker) = (c.mine_of(alice), c.s.revenue.mine_today, c.s.forward.maker);
    let fx = c.run(alice, open(Side::Buy, 1_000 * MINE, 0));
    // By hand: 1,000 MINE covers 498,753,117 whole sets, 997.506234 MINE, with their fee of
    // 0.25% on top, 2.493765585 MINE. The 0.000000415 left of the offer is not taken.
    let (fee, cost, sets) = taken(1_000 * MINE);
    assert_eq!(
        (fee, cost, sets),
        (
            2_493_765_585_000_000_000,
            997_506_234 * MINE / 1_000_000,
            498_753_117
        )
    );
    assert!(cost + fee <= 1_000 * MINE && 1_000 * MINE - cost - fee < SET);
    // The pool takes the Sell shares and keeps its product: it keeps `ceil(b s / (s + x))`.
    let kept = ratio_up(POOL, POOL, POOL + sets);
    let shares = sets + (POOL - kept);
    assert_eq!((kept, shares), (174_502_664_299, 996_088_818));
    assert_eq!(
        fx,
        vec![Effect::FwdTraded {
            account: Some(alice),
            side: Side::Buy,
            opened: true,
            mine: cost,
            shares,
            fee,
        }]
    );
    assert_eq!(c.mine_of(alice), before - cost - fee);
    assert_eq!(shares_of(&c, alice), (shares, 0));
    let f = &c.s.forward;
    assert_eq!((f.pool_buy, f.pool_sell), (kept, POOL + sets));
    assert_eq!(
        (f.sets, f.pot, f.held_buy),
        (POOL + sets, INIT_POOL_MINE + cost, shares)
    );
    // The fee is the maker's (decision 123), and nothing of it goes to stakers.
    assert_eq!(c.s.forward.maker, maker + fee);
    assert_eq!(c.s.revenue.mine_today, revenue);
    // The price rose, and is what the pool's shares say.
    assert_eq!(c.s.forward_price(), 1_002_854_079);
    // The day's two sums: the notional, and what it cost in MINE at the trade's price.
    assert_eq!((f.day_units, f.day_mine), (shares, shares * SET - cost));
}

#[test]
fn a_sell_is_the_same_with_the_sides_changed_and_what_does_not_make_a_set_is_not_taken() {
    let mut c = chain(real(), true);
    let bob = u(2);
    let before = c.mine_of(bob);
    // 400 MINE and a little that makes no whole set.
    let offer = 400 * MINE + SET / 2;
    c.run(bob, open(Side::Sell, offer, 0));
    let (fee, cost, sets) = taken(offer);
    let kept = ratio_up(POOL, POOL, POOL + sets);
    assert_eq!(shares_of(&c, bob), (0, sets + POOL - kept));
    // Only whole sets and the fee on them left the account.
    assert_eq!(c.mine_of(bob), before - cost - fee);
    assert!(offer - cost - fee > 0);
    let f = &c.s.forward;
    assert_eq!((f.pool_buy, f.pool_sell), (POOL + sets, kept));
    assert!(c.s.forward_price() < 1_000_000_000);
    // A Sell share costs `1 / K`: the day's MINE notional is what was posted.
    assert_eq!((f.day_units, f.day_mine), (sets + POOL - kept, sets * SET));
}

#[test]
fn a_trade_that_gives_less_than_its_least_moves_nothing() {
    let mut c = chain(real(), true);
    // What the pool gives a lone buy of 1,000 MINE now, and one share more.
    let gives = 996_088_818;
    c.refuse_tx(
        u(1),
        open(Side::Buy, 1_000 * MINE, gives + 1),
        Refusal::FwdUnmet,
    );
    c.run(u(1), open(Side::Buy, 1_000 * MINE, gives));
    // A close likewise: the least is in MINE.
    let (shares, _) = shares_of(&c, u(1));
    c.refuse_tx(
        u(1),
        close(Side::Buy, shares, Amount::MAX),
        Refusal::FwdUnmet,
    );
}

#[test]
fn a_trade_under_the_least_a_trade_may_be_is_refused() {
    let mut c = chain(real(), true);
    // No whole set.
    c.refuse_tx(u(1), open(Side::Buy, SET / 2, 0), Refusal::FwdTooSmall);
    // Whole sets, and under a tenth of a MINE of them.
    c.refuse_tx(u(1), open(Side::Sell, MINE / 20, 0), Refusal::FwdTooSmall);
    c.refuse_tx(u(1), open(Side::Sell, 0, 0), Refusal::ZeroAmount);
    // A tenth of a MINE of sets, with its fee, is taken.
    c.run(u(1), open(Side::Buy, MINE / 10 + MINE / 1_000, 0));
}

#[test]
fn only_ordinary_mine_is_posted_and_no_more_than_the_account_holds() {
    let mut c = chain(real(), false);
    // Account 5 holds 250 ordinary MINE.
    c.refuse_tx(u(5), open(Side::Buy, 251 * MINE, 0), Refusal::Insufficient);
    // A grant's bound MINE is not ordinary MINE (GDD 9.3). Mined MINE is (decision 150).
    let account = c.s.accounts.get_mut(&u(6)).unwrap();
    account.bound = core::mem::take(&mut account.mine);
    c.refuse_tx(u(6), open(Side::Buy, 10 * MINE, 0), Refusal::Insufficient);
}

#[test]
fn the_treasury_and_the_projects_keys_do_not_trade_the_forward() {
    let mut c = chain(real(), false);
    c.s.rule[RuleAccount::Investors.index()] -= M;
    c.s.accounts.get_mut(&treasury()).unwrap().mine += M;
    c.refuse_tx(
        treasury(),
        open(Side::Buy, 10 * MINE, 0),
        Refusal::NotAllowed,
    );
    c.refuse_tx(treasury(), TxBody::FwdClaim, Refusal::FwdNoPosition);
}

#[test]
fn a_buy_share_and_a_sell_share_held_together_are_a_set_and_come_back_as_mine() {
    let mut c = chain(real(), true);
    let alice = u(1);
    c.run(alice, open(Side::Buy, 1_000 * MINE, 0));
    let (buy, _) = shares_of(&c, alice);
    let before = c.mine_of(alice);
    let pot = c.s.forward.pot;
    // Selling for less than the Buy shares held: every Sell share pairs with a Buy share.
    c.run(alice, open(Side::Sell, 300 * MINE, 0));
    let (buy_after, sell_after) = shares_of(&c, alice);
    assert_eq!(sell_after, 0);
    let pairs = buy - buy_after;
    let (fee, cost, _) = taken(300 * MINE);
    assert_eq!(c.mine_of(alice), before - cost - fee + pairs * SET);
    assert_eq!(c.s.forward.pot, pot + cost - pairs * SET);
}

// ---- Closing ----

#[test]
fn a_close_sells_shares_back_for_mine_and_a_round_trip_loses_both_fees() {
    let mut c = chain(real(), true);
    let alice = u(1);
    let start = c.mine_of(alice);
    let pool_before = (c.s.forward.pool_buy, c.s.forward.pool_sell);
    c.run(alice, open(Side::Buy, 1_000 * MINE, 0));
    let (shares, _) = shares_of(&c, alice);
    let fx = c.run(alice, close(Side::Buy, shares, 0));
    let Effect::FwdTraded {
        mine: gross, fee, ..
    } = fx[0]
    else {
        panic!("{fx:?}")
    };
    // By the independent calculation: 498,753,116 sets come back, one set less than went in.
    assert_eq!(gross, 498_753_116 * SET);
    assert_eq!(fee, gross * 25 / 10_000);
    assert_eq!(shares_of(&c, alice), (0, 0));
    assert!(!c.s.positions.contains_key(&alice));
    // The round trip cost the two fees and the one set rounding kept: 4.99 MINE of 1,000.
    let lost = start - c.mine_of(alice);
    assert_eq!(lost, taken(1_000 * MINE).0 + fee + SET);
    // And the pool kept what rounding left: its product did not fall.
    let f = &c.s.forward;
    assert!(f.pool_buy * f.pool_sell >= pool_before.0 * pool_before.1);
    assert_eq!(f.held_buy, 0);
}

#[test]
fn a_close_needs_the_shares_and_takes_out_the_least_a_trade_may_unless_it_is_the_whole_position() {
    let mut c = chain(real(), true);
    let alice = u(1);
    c.refuse_tx(alice, close(Side::Buy, 1, 0), Refusal::FwdNoPosition);
    c.run(alice, open(Side::Buy, 100 * MINE, 0));
    let (shares, _) = shares_of(&c, alice);
    c.refuse_tx(
        alice,
        close(Side::Buy, shares + 1, 0),
        Refusal::FwdNoPosition,
    );
    c.refuse_tx(alice, close(Side::Sell, 1, 0), Refusal::FwdNoPosition);
    c.refuse_tx(alice, close(Side::Buy, 0, 0), Refusal::ZeroAmount);
    // A part too small to take a tenth of a MINE out.
    c.refuse_tx(alice, close(Side::Buy, 1_000, 0), Refusal::FwdTooSmall);
    // All but a little, then the little: the last close is the whole position, and may be small.
    c.run(alice, close(Side::Buy, shares - 1_000, 0));
    c.run(alice, close(Side::Buy, 1_000, 0));
    assert!(!c.s.positions.contains_key(&alice));
}

#[test]
fn no_trade_leaves_the_pool_with_an_empty_side_or_a_smaller_product() {
    // The largest trades there can be, each way, and the smallest.
    let whole = 400_000_000 * MINE;
    for (buy, sell) in [(POOL, POOL), (1, POOL), (POOL, 1), (1, 1), (3, 7)] {
        for side in [Side::Buy, Side::Sell] {
            for offer in [2 * SET, 1_000 * MINE, whole] {
                let Some(o) = forward::open(buy, sell, SET, side, offer, 25) else {
                    panic!("an offer of a set or more opens a position")
                };
                assert!(o.pool_buy >= 1 && o.pool_sell >= 1);
                assert!(o.pool_buy * o.pool_sell >= buy * sell);
                assert!(o.cost + o.fee <= offer && o.shares >= o.sets);
            }
            for shares in [1, POOL / 3, POOL * 1_000] {
                let c = forward::close(buy, sell, SET, side, shares, 25).unwrap();
                assert!(c.pool_buy >= 1 && c.pool_sell >= 1);
                assert!(c.pool_buy * c.pool_sell >= buy * sell);
                assert!(c.sets <= shares && c.gross == c.sets * SET);
            }
        }
    }
    // The largest offer there is leaves one Buy share in the pool, and one whose sums cannot
    // fit is refused: nothing wraps.
    let most = forward::open(POOL, POOL, SET, Side::Buy, Amount::MAX, 25).unwrap();
    assert!(most.pool_buy == 1 && most.cost.checked_add(most.fee).is_some());
    assert_eq!(
        forward::open(Amount::MAX, Amount::MAX, 1, Side::Buy, Amount::MAX, 0),
        None
    );
    assert_eq!(forward::open(0, POOL, SET, Side::Buy, MINE, 25), None);
    assert_eq!(forward::close(POOL, 0, SET, Side::Buy, 5, 25), None);
}

// ---- The day's price ----

#[test]
fn a_days_price_is_its_volume_weighted_average_by_the_integer_rule() {
    let mut c = chain(staged(), true);
    c.run(u(1), open(Side::Buy, 1_000 * MINE, 0));
    c.run(u(2), open(Side::Sell, 400 * MINE, 0));
    let f = &c.s.forward;
    // U is the notional of both trades. M is what it cost in MINE at each trade's price: for
    // the Buy shares their sets less what was paid, for the Sell shares what was paid.
    let (a, b) = (996_088_818u128, 399_912_155u128);
    let (units, mine) = (a + b, a * SET - taken(1_000 * MINE).1 + taken(400 * MINE).1);
    assert_eq!((f.day_units, f.day_mine), (units, mine));
    let day = c.s.forward.day;
    let fx = to_day(&mut c, day + 1);
    // p = floor(U * 10^21 / M), and by the independent calculation 0.001001669744.
    let price = ratio(units, SCALE, mine);
    assert_eq!(price, 1_001_669_744);
    assert!(fx.contains(&Effect::FwdDay { day, price }));
    // (The days before the trade had none, and took the opening price.)
    assert_eq!(c.s.forward.prices.last(), Some(&price));
    assert!(c.s.forward.prices[..c.s.forward.prices.len() - 1]
        .iter()
        .all(|p| *p == 1_000_000_000));
    // It lies between the two prices the pool showed, and is neither.
    assert!(price > 1_000_000_000 && price < 1_002_854_079);
    assert_eq!((c.s.forward.day_units, c.s.forward.day_mine), (0, 0));
}

#[test]
fn a_day_with_no_trade_takes_the_pools_price_at_the_days_last_block() {
    let mut c = chain(staged(), true);
    c.run(u(1), open(Side::Buy, 1_000 * MINE, 0));
    let day = c.s.forward.day;
    to_day(&mut c, day + 1);
    let showing = c.s.forward_price();
    assert_eq!(showing, 1_002_854_079);
    // Three days with no trade, two of them with no block at all.
    to_day(&mut c, day + 4);
    let prices = &c.s.forward.prices;
    assert_eq!(prices[prices.len() - 3..], [showing, showing, showing]);
    // The day of the trade took its traded price, which is not the pool's.
    assert_eq!(prices[prices.len() - 4], 1_001_425_009);
}

#[test]
fn a_trade_in_the_first_block_of_a_day_counts_in_that_day_and_not_the_one_before() {
    let mut c = chain(staged(), true);
    let day = c.s.forward.day;
    let p = c.s.params.clone();
    // The last millisecond of the day, then the first of the next with a trade in it.
    c.at(
        p.genesis_ms + (day + 1) * p.forward.day_ms - 1,
        None,
        vec![],
    );
    assert_eq!(c.s.forward.day, day);
    let item = c.tx(u(1), open(Side::Buy, 1_000 * MINE, 0));
    let fx = c.at(
        p.genesis_ms + (day + 1) * p.forward.day_ms,
        None,
        vec![item],
    );
    // The day that closed had no trade: its price is the pool's before this block's trade.
    assert!(fx.contains(&Effect::FwdDay {
        day,
        price: 1_000_000_000
    }));
    assert_eq!(c.s.forward.day, day + 1);
    assert_eq!(c.s.forward.day_units, 996_088_818);
}

// ---- Settlement ----

/// Alice buys with 1,000 MINE and Bob sells with 400 on the first day; both hold to expiry.
fn held_to_expiry() -> (Chain, Amount, Amount) {
    let mut c = chain(staged(), true);
    c.run(u(1), open(Side::Buy, 1_000 * MINE, 0));
    c.run(u(2), open(Side::Sell, 400 * MINE, 0));
    let opened = c.s.forward.opened_day;
    to_day(&mut c, opened + 34);
    assert!(c.s.forward.open && c.s.forward.contract == 1);
    (c, 996_088_818, 399_912_155)
}

#[test]
fn a_contract_settles_on_the_plain_mean_of_its_last_thirty_daily_prices_and_pays_every_share() {
    let (mut c, alice_shares, bob_shares) = held_to_expiry();
    let (alice, bob) = (u(1), u(2));
    let (maker_before, maker_in) = (c.s.forward.maker, c.s.forward.pool_in);
    let total = total_mine(&c.s);
    let opened = c.s.forward.opened_day;
    let fx = to_day(&mut c, opened + 35);
    // The last 30 days had no trade: each took the pool's price, so S is that price, and the
    // first day's traded price is outside the window.
    let s_price = 1_001_706_265;
    let Some(Effect::FwdSettled {
        contract: 1,
        price,
        maker,
        bank: 0,
        reserved,
    }) = fx
        .iter()
        .find(|e| matches!(e, Effect::FwdSettled { .. }))
        .cloned()
    else {
        panic!("{fx:?}")
    };
    assert_eq!(price, s_price);
    // By the rule, computed apart: a Sell share of n units is paid floor(n * 10^21 / S), and a
    // Buy share the rest of its set, rounded down.
    let bob_paid = ratio(bob_shares, SCALE, s_price);
    let alice_paid = alice_shares * SET - ratio_up(alice_shares, SCALE, s_price);
    assert_eq!(alice_paid, 997_785_514_473_236_862_504);
    assert_eq!(bob_paid, 399_230_961_184_015_356_038);
    assert_eq!(reserved, alice_paid + bob_paid);
    // Nobody is paid until they touch the forward; what is theirs is set aside.
    let record = c.s.settled[&1];
    assert_eq!(
        (record.buy, record.sell, record.pot),
        (alice_shares, bob_shares, reserved)
    );
    // Everything else in the pot returned to the maker, and no MINE was made or lost.
    assert_eq!(total_mine(&c.s), total);
    // Alice takes hers by a claim, Bob by trading the next contract.
    let before = (c.mine_of(alice), c.mine_of(bob));
    let fx = c.run(alice, TxBody::FwdClaim);
    assert_eq!(
        fx,
        vec![Effect::FwdPaid {
            account: alice,
            mine: alice_paid
        }]
    );
    assert_eq!(c.mine_of(alice), before.0 + alice_paid);
    c.refuse_tx(alice, TxBody::FwdClaim, Refusal::FwdNoPosition);
    let offer = 10 * MINE;
    c.run(bob, open(Side::Buy, offer, 0));
    let cost = offer * 10_000 / 10_025 / c.s.forward.set * c.s.forward.set;
    assert_eq!(
        c.mine_of(bob),
        before.1 + bob_paid - cost - cost * 25 / 10_000
    );
    // The last position is paid: the record is gone and nothing of it is left anywhere.
    assert!(c.s.settled.is_empty());
    assert_eq!(total_mine(&c.s), total);
    // Alice bought at 0.0010005 on average and it settled at 0.0010006: she ends a little
    // behind what she posted only by the fee and the pool's spread, and Bob likewise.
    assert!(alice_paid < 998 * MINE + MINE && alice_paid > 997 * MINE);
    assert!(bob_paid > 399 * MINE && bob_paid < 400 * MINE);
    // What the maker took back is the pot less the two, so its loss is what they gained. (The
    // pot held the maker's first pool and what it had added of the last days' doubling, a
    // slice a block.)
    assert_eq!(
        maker,
        maker_in + taken(1_000 * MINE).1 + taken(400 * MINE).1 - alice_paid - bob_paid
    );
    assert!(maker_in > INIT_POOL_MINE && maker_in <= 2 * INIT_POOL_MINE);
    assert!(c.s.forward.maker > maker_before);
}

#[test]
fn the_next_contract_opens_at_the_settlement_price_with_its_floor_at_half() {
    let (mut c, _, _) = held_to_expiry();
    let opened = c.s.forward.opened_day;
    let fx = to_day(&mut c, opened + 35);
    let f = &c.s.forward;
    let s_price = 1_001_706_265;
    assert_eq!((f.contract, f.open, f.opened_day), (2, true, opened + 35));
    assert_eq!(
        (f.last_price, f.last_floor, f.last_set),
        (s_price, FLOOR, SET)
    );
    // Half of S, rounded down, and both sides of the new pool equal: it shows twice its floor,
    // which is S to within one unit of price.
    assert_eq!(f.floor, s_price / 2);
    assert_eq!(f.set, SCALE / f.floor);
    assert_eq!(f.pool_buy, f.pool_sell);
    assert_eq!(c.s.forward_price(), s_price - 1);
    assert_eq!(f.pool_in, INIT_POOL_MINE / f.set * f.set);
    assert!(f.prices.is_empty() && f.steps == 0);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::FwdListed {
            contract: 2,
            floor,
            ..
        } if *floor == s_price / 2
    )));
    // A position of the old contract cannot be closed in the new one: it is paid, not traded.
    c.refuse_tx(u(1), close(Side::Buy, 5, 0), Refusal::FwdNoPosition);
}

#[test]
fn a_contract_nobody_traded_settles_at_its_opening_price_and_returns_every_unit_to_the_maker() {
    let mut c = chain(staged(), false);
    let (maker, pot) = (c.s.forward.maker, c.s.forward.pot);
    let opened = c.s.forward.opened_day;
    let fx = to_day(&mut c, opened + 35);
    assert!(fx.contains(&Effect::FwdSettled {
        contract: 1,
        price: 1_000_000_000,
        maker: pot,
        bank: 0,
        reserved: 0,
    }));
    assert!(c.s.settled.is_empty());
    // Not a unit of dust: the maker has what it had, less the next pool's sets.
    let f = &c.s.forward;
    assert_eq!(f.maker + f.pot, maker + pot);
    assert_eq!((f.contract, f.floor), (2, FLOOR));
}

#[test]
fn rounding_at_settlement_leaves_at_most_one_unit_a_position_and_it_goes_to_the_maker() {
    let mut c = chain(staged(), true);
    // Many positions of awkward sizes on both sides.
    for (n, mine) in [(1u8, 777u128), (2, 1_313), (3, 91), (4, 20_011)] {
        let side = if n % 2 == 0 { Side::Sell } else { Side::Buy };
        c.run(u(n), open(side, mine * MINE + 12_345_678_901, 0));
    }
    let total = total_mine(&c.s);
    let opened = c.s.forward.opened_day;
    to_day(&mut c, opened + 35);
    let record = c.s.settled[&1];
    let mut paid = 0;
    let maker_before = c.s.forward.maker;
    for n in 1..=4 {
        let before = c.mine_of(u(n));
        c.run(u(n), TxBody::FwdClaim);
        paid += c.mine_of(u(n)) - before;
    }
    // What was set aside covered every payout, and passed them by at most a unit a position.
    let dust = record.pot - paid;
    assert!(dust <= 4, "{dust}");
    assert_eq!(c.s.forward.maker, maker_before + dust);
    assert!(c.s.settled.is_empty());
    assert_eq!(total_mine(&c.s), total);
}

#[test]
fn a_position_opened_in_the_last_block_before_settlement_is_paid_by_the_same_rule() {
    let (mut c, _, _) = held_to_expiry();
    let carol = u(3);
    // The last block of the last day: the settlement price is already all but fixed, at the
    // price the pool shows, and a buyer pays that price and the fee.
    let p = c.s.params.clone();
    let opened = c.s.forward.opened_day;
    let last = p.genesis_ms + (opened + 35) * p.forward.day_ms - 1;
    let item = c.tx(carol, open(Side::Buy, 50_000 * MINE, 0));
    let before = c.mine_of(carol);
    c.at(last, None, vec![item]);
    let (shares, _) = shares_of(&c, carol);
    let posted = before - c.mine_of(carol);
    to_day(&mut c, opened + 35);
    let record = c.s.settled[&1];
    // Its day's price is in the mean with a thirtieth's weight, and it moved S by that much.
    assert!(record.price > 1_001_706_265 && record.price < 1_012_000_000);
    c.run(carol, TxBody::FwdClaim);
    let back = c.mine_of(carol) + posted - before;
    assert_eq!(back, buy_pay(shares, SET, FLOOR, record.price));
    // It paid the pool's rising price and the fee, and settled on a mean it moved by a
    // thirtieth of that: it lost 1.4% of what it posted, to the maker and to stakers. Nothing
    // was gained by being last.
    assert!(
        back < posted && posted - back > posted / 100,
        "{posted} {back}"
    );
}

// ---- The floor's step ----

/// Pushes the price to about 3.5 times the floor with one large buy and holds it for 31 days of
/// a long staged contract.
fn pushed() -> (Chain, Amount) {
    let mut p = staged();
    p.forward.life_days = 200;
    let mut c = chain(p, true);
    c.run(u(1), open(Side::Buy, 600_000 * MINE, 0));
    let (shares, _) = shares_of(&c, u(1));
    assert!(c.s.forward_price() > 3 * FLOOR);
    (c, shares)
}

/// Closes one day at a time until the floor has stepped; returns how many days closed.
fn to_step(c: &mut Chain) -> u64 {
    let opened = c.s.forward.opened_day;
    let mut day = c.s.forward.day - opened;
    while c.s.forward.steps == 0 {
        day += 1;
        assert!(day < 150, "no step in 150 days");
        to_day(c, opened + day);
    }
    day
}

#[test]
fn the_floor_steps_only_when_the_mean_has_stood_at_three_floors_for_a_whole_window() {
    let (mut c, _) = pushed();
    let showing = c.s.forward_price();
    assert_eq!(showing, 4_172_078_963);
    let opened = c.s.forward.opened_day;
    // Thirty closed days fill the window, and its mean is over three floors from then on. The
    // floor does not move: the mean must stand there at thirty daily closes, one after another
    // (decision 124).
    for day in 1..=58 {
        to_day(&mut c, opened + day);
        assert_eq!(
            (c.s.forward.floor, c.s.forward.steps),
            (FLOOR, 0),
            "day {day}"
        );
        let counted = if day >= 30 { day - 29 } else { 0 };
        assert_eq!(u64::from(c.s.forward.step_days), counted, "day {day}");
    }
    let fx = to_day(&mut c, opened + 59);
    // The thirtieth such close: the floor moves to half the least of the mean, the last day's
    // price and the price showing, which here are one price.
    let f = &c.s.forward;
    assert_eq!(
        (f.floor, f.steps, f.step_days, f.step_due),
        (showing / 2, 1, 0, false)
    );
    assert_eq!(f.set, SCALE / f.floor);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::FwdStepped { floor, .. } if *floor == showing / 2)));
    // The floor is under the price, and the pool was made again at the price then showing,
    // with the MINE the old pool had and no more.
    let now = c.s.forward_price();
    assert!(f.floor * 2 <= now + 1 && now <= showing && showing - now < 10);
    assert!(f.pool_in <= INIT_POOL_MINE && f.pool_in > INIT_POOL_MINE - f.set);
}

#[test]
fn a_mean_that_falls_back_under_three_floors_starts_the_count_again() {
    let (mut c, shares) = pushed();
    let opened = c.s.forward.opened_day;
    for day in 1..=45 {
        to_day(&mut c, opened + day);
    }
    assert_eq!(c.s.forward.step_days, 16);
    // The buyer sells out: the price is back near the opening, and within days the mean of
    // thirty is under three floors again.
    c.run(u(1), close(Side::Buy, shares, 0));
    for day in 46..=75 {
        to_day(&mut c, opened + day);
    }
    assert_eq!(
        (c.s.forward.step_days, c.s.forward.steps, c.s.forward.floor),
        (0, 0, FLOOR)
    );
}

#[test]
fn a_step_that_is_due_waits_for_a_block_where_the_pool_shows_a_price_near_the_last_days() {
    let (mut c, _) = pushed();
    let opened = c.s.forward.opened_day;
    for day in 1..=58 {
        to_day(&mut c, opened + day);
    }
    // In the last block before the step would be due, someone buys the price up 6%: the day's
    // price is that trade's, half way, and the pool shows more than 2% over it.
    let p = c.s.params.clone();
    let item = c.tx(u(2), open(Side::Buy, 60_000 * MINE, 0));
    c.at(
        p.genesis_ms + (opened + 59) * p.forward.day_ms - 1,
        None,
        vec![item],
    );
    to_day(&mut c, opened + 59);
    let f = &c.s.forward;
    assert!(
        f.step_due && f.steps == 0,
        "the step is due and is not carried out at a pushed price"
    );
    assert!(!forward::in_band(
        c.s.forward_price(),
        c.s.forward_reference(),
        200
    ));
    // It is carried out in the first block where the price is near the last closed day's: here
    // the next day's first, once a day has closed at the price the pool shows.
    c.block(vec![]);
    assert_eq!(c.s.forward.steps, 0);
    to_day(&mut c, opened + 60);
    assert_eq!(c.s.forward.steps, 1);
}

#[test]
fn a_step_pays_each_buy_share_the_mine_between_the_floors_and_changes_nobodys_total() {
    let (mut c, shares) = pushed();
    let alice = u(1);
    // Bob sells a little, so that there is a seller whose position the step must not touch.
    c.run(u(2), open(Side::Sell, 1_000 * MINE, 0));
    let (_, bob_shares) = shares_of(&c, u(2));
    let total = total_mine(&c.s);
    to_step(&mut c);
    let f = c.s.forward.clone();
    assert_eq!(f.steps, 1);
    let between = SET - f.set;
    // Owed, not yet paid: the account is paid when it next touches the forward.
    assert_eq!(f.owed, shares * between);
    assert_eq!(c.s.positions[&alice].set, SET);
    let before = c.mine_of(alice);
    c.run(alice, TxBody::FwdClaim);
    assert_eq!(c.mine_of(alice), before + shares * between);
    assert_eq!((c.s.forward.owed, c.s.positions[&alice].set), (0, f.set));
    assert_eq!(shares_of(&c, alice), (shares, 0));
    // A buyer's total is unchanged at any settlement price over the new floor: what it was
    // paid and what its smaller set can still pay add up to what the old set would have paid.
    for price in [2 * f.floor, 3 * f.floor, 100 * f.floor] {
        assert_eq!(
            shares * between + buy_pay(shares, f.set, f.floor, price),
            buy_pay(shares, SET, FLOOR, price)
        );
        // A seller's worst loss is unchanged, and so is what it is paid over the new floor.
        assert_eq!(
            sell_pay(bob_shares, f.set, f.floor, price),
            sell_pay(bob_shares, SET, FLOOR, price)
        );
    }
    // The most a seller can still win is less: at the new floor, not the old.
    assert!(sell_pay(bob_shares, f.set, f.floor, 0) < sell_pay(bob_shares, SET, FLOOR, 0));
    assert_eq!(shares_of(&c, u(2)), (0, bob_shares));
    assert_eq!(total_mine(&c.s), total);
}

#[test]
fn the_floor_never_steps_in_a_contracts_last_thirty_days() {
    // A contract of 59 days: its thirtieth day is already inside its last thirty.
    let mut p = staged();
    p.forward.life_days = 59;
    let mut c = chain(p, true);
    c.run(u(1), open(Side::Buy, 600_000 * MINE, 0));
    let opened = c.s.forward.opened_day;
    for day in 30..59 {
        to_day(&mut c, opened + day);
        assert_eq!(
            (c.s.forward.floor, c.s.forward.steps),
            (FLOOR, 0),
            "day {day}"
        );
    }
    // And it settles over three floors with its floor where it opened.
    to_day(&mut c, opened + 59);
    assert_eq!(c.s.settled[&1].floor, FLOOR);
    assert!(c.s.settled[&1].price > 3 * FLOOR);
}

// ---- The maker ----

#[test]
fn the_maker_can_lose_what_it_put_into_sets_and_no_more() {
    // The worst case each way: one buyer takes the price as far as a whole account can, and it
    // settles there; one seller takes it to the floor, and it settles there.
    for side in [Side::Buy, Side::Sell] {
        let mut c = chain(staged(), true);
        let maker = c.s.forward.maker + c.s.forward.pot;
        c.run(u(1), open(side, 1_000_000 * MINE, 0));
        let opened = c.s.forward.opened_day;
        to_day(&mut c, opened + 35);
        c.run(u(1), TxBody::FwdClaim);
        let f = &c.s.forward;
        let now = f.maker + f.pot;
        // It lost, and what it lost is less than the million it had in the pool.
        assert!(
            now < maker && maker - now < M,
            "{side:?}: {}",
            (maker - now) / MINE
        );
    }
}

#[test]
fn the_depth_follows_the_supply_a_slice_a_block_and_is_never_more_than_two_fifths_of_what_the_maker_holds(
) {
    let mut p = staged();
    p.forward.life_days = 200;
    let mut c = chain(p, false);
    assert_eq!(c.s.forward.pool_in, INIT_POOL_MINE);
    // 2% of what is mined is under 350,000 MINE: the depth stays at its least.
    let opened = c.s.forward.opened_day;
    to_day(&mut c, opened + 30);
    assert_eq!(
        (c.s.forward.pool_in, c.s.forward.depth_due),
        (INIT_POOL_MINE, 0)
    );
    // With the schedule's whole 150 million mined, 2% is 3 million, clamped to depth_most
    // (1.75 million): at the next thirtieth day the schedule asks for 1.4 million more.
    fill_mined(&mut c);
    let fx = to_day(&mut c, opened + 60);
    let asked = 1_750_000 * MINE - INIT_POOL_MINE;
    // It is not added whole (decision 125): one hundredth in this block, and one in each block
    // after, at the pool's own ratio, so the price does not move.
    let slice = asked / 100;
    assert!(fx.contains(&Effect::FwdDeepened {
        mine: slice / SET * SET
    }));
    assert_eq!(c.s.forward.depth_due, asked - slice);
    for _ in 0..98 {
        c.block(vec![]);
    }
    assert!(c.s.forward.depth_due > 0);
    c.block(vec![]);
    let depth = c.s.forward.pool_in;
    assert_eq!(c.s.forward.depth_due, 0);
    assert!(
        (1_750_000 * MINE - 100 * SET..=1_750_000 * MINE).contains(&depth),
        "{depth}"
    );
    assert_eq!(c.s.forward_price(), 1_000_000_000);
    // When the last thirty days begin, as much again, capped at two fifths of what the maker holds.
    to_day(&mut c, opened + 170);
    for _ in 0..100 {
        c.block(vec![]);
    }
    let cap = (c.s.params.forward.maker_mine * 2 / 5).min(2 * depth);
    assert!(c.s.forward.pool_in > cap - 100 * SET && c.s.forward.pool_in <= cap);
    // A maker with little left puts in two fifths of what it holds and no more.
    let mut poor = real();
    poor.forward.maker_mine = 500_000 * MINE;
    poor.forward.bank_mine = 5 * M;
    let s = State::genesis(poor).unwrap();
    assert_eq!(s.forward.pool_in, 500_000 * MINE * 2 / 5);
    assert!(s.forward_live());
}

#[test]
fn the_maker_adds_no_depth_while_the_pool_shows_a_price_away_from_the_last_days() {
    let mut p = staged();
    p.forward.life_days = 200;
    let mut c = chain(p, true);
    let opened = c.s.forward.opened_day;
    fill_mined(&mut c);
    // In the last block before the schedule's review, a buyer pushes the price well past 0.5%.
    to_day(&mut c, opened + 29);
    let p = c.s.params.clone();
    let item = c.tx(u(1), open(Side::Buy, 100_000 * MINE, 0));
    c.at(
        p.genesis_ms + (opened + 30) * p.forward.day_ms - 1,
        None,
        vec![item],
    );
    let fx = to_day(&mut c, opened + 30);
    // The depth is asked for, and none is added: the pool shows well over the day's price.
    assert!(
        c.s.forward.depth_due >= 1_400_000 * MINE
            && c.s.forward.pool_in < INIT_POOL_MINE + 110_000 * MINE
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::FwdDeepened { .. })));
    for _ in 0..20 {
        let fx = c.block(vec![]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::FwdDeepened { .. })));
    }
    // The buyer closes: the price is back inside the band of the last day's, and the maker adds.
    let (shares, _) = shares_of(&c, u(1));
    c.run(u(1), close(Side::Buy, shares / 2, 0));
    let fx = c.block(vec![]);
    assert!(
        fx.iter().any(|e| matches!(e, Effect::FwdDeepened { .. })),
        "{}",
        c.s.forward_price()
    );
}

// ---- The bank ----

/// A block's draw: the mood's byte and the direction's sixteen.
fn drawn(mood: u8, direction: u128) -> [u8; 32] {
    let mut value = [0u8; 32];
    value[0] = mood;
    value[1..17].copy_from_slice(&direction.to_be_bytes());
    value
}

/// The next block, `dt` later, with a draw and some items.
fn seeded(c: &mut Chain, dt: u64, seed: [u8; 32], items: Vec<mine_kernel::Item>) -> Vec<Effect> {
    let inputs = mine_kernel::BlockInputs {
        height: c.s.height + 1,
        time_ms: c.s.time_ms + dt,
        beacon: None,
        seed,
        items,
    };
    c.apply(&inputs)
}

/// Empty blocks up to the bank's next block, and then that block with a draw, `dt` after the
/// one before it.
fn bank_block(c: &mut Chain, dt: u64, seed: [u8; 32]) -> Vec<Effect> {
    let every = c.s.params.forward.bank_blocks;
    while (c.s.height + 1) % every != 1 % every {
        c.block(vec![]);
    }
    seeded(c, dt, seed, vec![])
}

fn next_period(c: &mut Chain, seed: [u8; 32]) -> Vec<Effect> {
    bank_block(c, 200, seed)
}

fn bank_trades(fx: &[Effect]) -> usize {
    count(fx, |e| matches!(e, Effect::FwdTraded { account: None, .. }))
}

#[test]
fn the_bank_trades_at_the_head_of_the_block_after_each_period_within_both_of_its_sizes() {
    let mut c = chain(real(), false);
    // Mood byte 1 keeps it calm; a direction under 5,000 of 10,000 buys with nothing held.
    let fx = next_period(&mut c, drawn(1, 1_234));
    let Some(Effect::FwdTraded {
        account: None,
        side: Side::Buy,
        opened: true,
        mine,
        shares,
        fee,
    }) = fx.first().cloned()
    else {
        panic!("{fx:?}")
    };
    // A calm trade is sized to move the price 0.2%: (b + s) * 0.2% / 2 sets, which is 700
    // MINE of 350,000. It is under 0.5% of what the bank holds.
    assert_eq!(mine, POOL / 500 * SET);
    assert_eq!(mine, 700 * MINE);
    // The fee is 0.25% of what it offered, which is the sets' MINE over 0.9975.
    assert_eq!(fee, 1_750_000_000_000_000_000);
    assert_eq!(shares, 699_301_397);
    let f = &c.s.forward;
    assert_eq!((f.bank.buy, f.bank.sell, f.bank.busy), (shares, 0, false));
    assert_eq!(f.bank.mine, 1_000_000 * MINE - mine - fee);
    // The price moved by 0.2% to within the first order.
    assert_eq!(c.s.forward_price(), 1_002_001_999);
    // Its trade is in the day's sums like anyone's.
    assert_eq!(f.day_units, shares);
    // No other block of the period trades, whatever it draws and whatever time it carries.
    let at = c.s.height;
    assert_eq!(c.s.forward.bank.traded, at);
    assert_eq!(at % 10, 1);
    for dt in [200, HOUR, 0, 5 * HOUR, 200, 200, 200, 200, 200] {
        assert_eq!(bank_trades(&seeded(&mut c, dt, drawn(1, 1_234), vec![])), 0);
    }
    // The block ten heights on does.
    assert_eq!(bank_trades(&seeded(&mut c, 200, drawn(1, 3), vec![])), 1);
    assert_eq!(c.s.forward.bank.traded, at + 10);
}

#[test]
fn no_transaction_lands_the_banks_trade_and_a_beacon_moves_nothing() {
    let mut c = chain(real(), false);
    let before = c.s.forward.clone();
    // The hour's mining beacon, landed in a block that is not the bank's: nothing.
    while (c.s.height + 1) % 10 == 1 {
        c.block(vec![]);
    }
    let p = c.s.params.clone();
    let at = p.genesis_ms + (c.s.epoch + 1) * p.epoch_ms;
    let mut b = beacon(c.s.epoch + 1, 1);
    b.value = drawn(1, 1_234);
    let fx = c.at(at, Some(b), vec![]);
    assert_eq!(bank_trades(&fx), 0);
    assert_eq!(c.s.forward.bank, before.bank);
    // The bank's block with no draw does not trade, and the period's trade is not made later.
    assert_eq!(bank_trades(&bank_block(&mut c, 200, [0; 32])), 0);
    assert_eq!(
        bank_trades(&seeded(&mut c, 200, drawn(1, 1_234), vec![])),
        0
    );
    assert_eq!(c.s.forward.bank, before.bank);
}

#[test]
fn no_leaders_choice_of_times_changes_which_block_draws_the_banks_trade_or_what_it_is() {
    // The same heights with every block's time chosen differently: as close as a block may
    // follow its parent, an hour apart, and the bank's own block early or late.
    let run = |before: u64, at_bank: u64| {
        let mut c = chain(real(), false);
        let mut trades = Vec::new();
        for _ in 0..3 {
            let every = c.s.params.forward.bank_blocks;
            while (c.s.height + 1) % every != 1 {
                seeded(&mut c, before, drawn(1, 9), vec![]);
            }
            let fx = seeded(&mut c, at_bank, drawn(1, 1_234), vec![]);
            trades.push((c.s.height, fx[0].clone()));
        }
        (trades, c.s.forward.bank)
    };
    let base = run(200, 200);
    assert_eq!(base.0.len(), 3);
    assert!(base
        .0
        .iter()
        .all(|(height, fx)| height % 10 == 1
            && matches!(fx, Effect::FwdTraded { account: None, .. })));
    for (before, at_bank) in [(1, 1), (200, 0), (0, 3_000), (40_000, 1), (1, 59_000)] {
        assert_eq!(run(before, at_bank), base, "{before} {at_bank}");
    }
}

#[test]
fn the_banks_trade_is_the_same_whatever_the_block_carries_and_is_carried_out_before_all_of_it() {
    let base = chain(real(), true);
    let seed = drawn(1, 1_234);
    // The bank's block, empty and with a large buy in it.
    let mut empty = base.clone();
    let alone = next_period(&mut empty, seed);
    let mut full = base.clone();
    while (full.s.height + 1) % 10 != 1 {
        full.block(vec![]);
    }
    let item = full.tx(u(1), open(Side::Buy, 50_000 * MINE, 0));
    let with = seeded(&mut full, 200, seed, vec![item]);
    // The bank's trade is the block's first effect and is identical: the transaction came
    // after it and changed nothing of it.
    assert!(matches!(alone[0], Effect::FwdTraded { account: None, .. }));
    assert_eq!(with[0], alone[0]);
    assert!(matches!(
        with[1],
        Effect::FwdTraded {
            account: Some(_),
            ..
        }
    ));
    assert_eq!(full.s.forward.bank, empty.s.forward.bank);
    // And the account bought at the price the bank left, not before it.
    let Effect::FwdTraded { shares, .. } = with[1] else {
        panic!()
    };
    let f = &empty.s.forward;
    let after_bank = forward::open(f.pool_buy, f.pool_sell, f.set, Side::Buy, 50_000 * MINE, 25);
    assert_eq!(shares, after_bank.unwrap().shares);
}

#[test]
fn a_replay_of_the_same_blocks_gives_the_same_trades_of_the_bank() {
    let run = || {
        let mut c = chain(real(), true);
        let mut all = Vec::new();
        for hour in 0..48u128 {
            // A draw that differs each hour, and now and then an account's trade beside it.
            let seed = drawn((hour * 37 % 251) as u8, hour * 7_919 % 10_000 + 1);
            all.extend(next_period(&mut c, seed));
            if hour % 5 == 0 {
                all.extend(c.run(u(1), open(Side::Sell, 3_000 * MINE, 0)));
            }
        }
        (all, c.s)
    };
    let (first, state) = run();
    let (again, state_again) = run();
    assert_eq!(first, again);
    assert_eq!(state, state_again);
    // Forty-eight hours, forty-eight trades, both ways and both moods among them.
    assert_eq!(bank_trades(&first), 48);
    let side = |s: Side| {
        count(
            &first,
            |e| matches!(e, Effect::FwdTraded { account: None, side, .. } if *side == s),
        )
    };
    assert!(side(Side::Buy) > 5 && side(Side::Sell) > 5);
}

#[test]
fn a_busy_trade_is_four_times_a_calm_one_and_the_mood_flips_one_time_in_eight() {
    let mut c = chain(real(), false);
    // Mood byte 0 flips calm to busy; of 256 values, the 32 multiples of eight flip.
    let fx = next_period(&mut c, drawn(0, 9_999));
    let Effect::FwdTraded { side, mine, .. } = fx[0] else {
        panic!("{fx:?}")
    };
    // Busy: 0.8% of the price. With nothing held and a direction over 5,000 it sells; a sell of
    // the same move from an even pool mints the same sets.
    assert_eq!((side, mine), (Side::Sell, 2_800 * MINE));
    assert!(c.s.forward.bank.busy);
    assert_eq!((0..=255u8).filter(|b| b.is_multiple_of(8)).count(), 32);
    // Never more than 2% of what the bank holds when busy: with 100,000 MINE it posts 2,000.
    let mut c = chain(real(), false);
    c.s.forward.bank.mine = 100_000 * MINE;
    c.s.rule[RuleAccount::MarketReserve.index()] += 1_000_000 * MINE - 100_000 * MINE;
    let fx = next_period(&mut c, drawn(0, 9_999));
    let Effect::FwdTraded { mine, fee, .. } = fx[0] else {
        panic!("{fx:?}")
    };
    assert!(mine + fee <= 2_000 * MINE && mine + fee > 2_000 * MINE - SET);
}

#[test]
fn the_bank_takes_back_every_set_it_holds_as_a_pair_and_leans_against_its_own_position() {
    let mut c = chain(real(), false);
    // It buys, then buys again: with a small position the lean is small.
    next_period(&mut c, drawn(1, 1));
    let held = c.s.forward.bank.buy;
    assert!(held > 0);
    next_period(&mut c, drawn(1, 9_999));
    let f = &c.s.forward;
    assert!(f.bank.buy > held && f.bank.sell == 0);
    // Give it a net position of a fifth of what it holds: now nine draws in ten buy the other
    // side. A draw of 8,999 sells; one of 9,000 buys.
    let mut heavy = c.clone();
    let f = &mut heavy.s.forward;
    let more = (500_000 * MINE) / f.set;
    f.bank.buy += more;
    f.kept_sell += more;
    f.sets += more;
    f.pot += more * SET;
    f.bank.mine -= more * SET;
    let mut sold = heavy.clone();
    let fx = next_period(&mut sold, drawn(1, 8_999));
    assert!(
        matches!(
            fx[0],
            Effect::FwdTraded {
                side: Side::Sell,
                ..
            }
        ),
        "{fx:?}"
    );
    // The Sell shares it bought paired at once: it holds one side only.
    assert_eq!(sold.s.forward.bank.sell, 0);
    assert!(sold.s.forward.bank.buy < heavy.s.forward.bank.buy);
    let fx = next_period(&mut heavy, drawn(1, 9_000));
    assert!(
        matches!(
            fx[0],
            Effect::FwdTraded {
                side: Side::Buy,
                ..
            }
        ),
        "{fx:?}"
    );
}

// ---- The end of incubation ----

#[test]
fn at_the_big_bang_the_contract_settles_and_what_the_maker_and_the_bank_hold_joins_the_liquidity() {
    let mut p = real();
    p.backstop_epoch = 24 * 40;
    let mut c = chain(p, true);
    c.run(u(1), open(Side::Buy, 1_000 * MINE, 0));
    let (shares, _) = shares_of(&c, u(1));
    let total = total_mine(&c.s);
    c.goto(40, 0, vec![]);
    assert!(c.s.ending.done);
    let f = &c.s.forward;
    assert!(!f.open && f.maker == 0 && f.bank.mine == 0 && c.s.rewards == 0);
    // The 30 days before the end had no trade: S is the price the pool showed.
    let record = c.s.settled[&1];
    assert_eq!(record.price, 1_002_854_079);
    assert_eq!(f.prices.len(), 30);
    // No contract is listed after it, and nobody can trade.
    assert_eq!(f.contract, 1);
    c.refuse_tx(u(2), open(Side::Buy, MINE, 0), Refusal::FwdShut);
    // The position is still paid, and what rounding left then joins the liquidity too.
    let (before, liquidity) = (c.mine_of(u(1)), c.rule(RuleAccount::Liquidity));
    c.run(u(1), TxBody::FwdClaim);
    let paid = buy_pay(shares, SET, FLOOR, record.price);
    assert_eq!(c.mine_of(u(1)), before + paid);
    assert_eq!(
        c.rule(RuleAccount::Liquidity),
        liquidity + record.pot - paid
    );
    assert_eq!(total_mine(&c.s), total);
}

// ---- What the Ember's removal leaves ----

#[test]
fn no_ember_exists_and_nothing_makes_or_moves_one() {
    let mut c = chain(real(), true);
    assert_eq!(mine_kernel::invariants::total_embers(&c.s), 0);
    c.refuse_tx(
        u(1),
        swap(mine_kernel::Asset::Mine, MINE, 0),
        Refusal::EmberEnded,
    );
    c.refuse_tx(
        u(1),
        swap(mine_kernel::Asset::Ember, 1, 0),
        Refusal::EmberEnded,
    );
    c.refuse_tx(u(1), send_embers(u(2), 1), Refusal::EmberEnded);
    c.refuse_tx(
        u(1),
        TxBody::SetWaiting {
            sell: mine_kernel::Asset::Mine,
            amount: MINE,
            min_out: 1,
            then_stake: false,
        },
        Refusal::EmberEnded,
    );
    // The hour's beacon trades nothing: no Ember's pool, and the forward's bank is not on it.
    let fx = c.land(beacon(c.s.epoch, 1));
    assert!(fx
        .iter()
        .all(|e| !matches!(e, Effect::BankTraded { .. } | Effect::BatchCleared { .. })));
    assert_eq!((c.s.pool.embers, c.s.pool.mine, c.s.bank.embers), (0, 0, 0));
    assert_eq!(mine_kernel::invariants::total_embers(&c.s), 0);
}

// ---- Session keys (`docs/build/KEYS.md`) ----

fn key() -> AccountId {
    mine_kernel::testkit::id(61)
}

fn grant(scope: u8, limit: Amount, expires: u64) -> TxBody {
    TxBody::Authorise {
        by: mine_kernel::Authority::AccountKey,
        grant: mine_kernel::KeyGrant {
            key: key(),
            scope,
            limit,
            tips: 0,
            expires,
        },
    }
}

/// One transaction of the session key for `account`, alone in a block. Returns its refusal.
fn by_key(c: &mut Chain, account: AccountId, body: TxBody) -> Option<Refusal> {
    let nonce = c.s.keys[&account].get(&key()).expect("the key").nonce;
    let item = mine_kernel::Item::Session {
        key: key(),
        tx: mine_kernel::Tx {
            signer: account,
            nonce,
            body,
        },
    };
    let fx = c.block(vec![item]);
    refusals(&fx).first().map(|(_, why)| *why)
}

#[test]
fn a_session_key_trades_the_forward_inside_its_trade_scope_and_its_daily_limit() {
    use mine_kernel::keys::{PLAY, TRADE};
    let mut p = real();
    p.key_day_blocks = 12;
    p.key_life_blocks = 1_000;
    let mut c = chain(p, false);
    let alice = u(1);
    c.run(alice, grant(TRADE, 10 * MINE, c.s.height + 500));
    // To the start of a key's day, so that the whole test is inside one.
    while !(c.s.height + 1).is_multiple_of(12) {
        c.block(vec![]);
    }
    let before = c.mine_of(alice);
    // Six MINE of the ten: carried out, and counted at what was offered.
    assert_eq!(by_key(&mut c, alice, open(Side::Buy, 6 * MINE, 0)), None);
    assert_eq!(c.s.keys[&alice].get(&key()).unwrap().spent, 6 * MINE);
    let (shares, _) = shares_of(&c, alice);
    assert!(shares > 0 && c.mine_of(alice) < before);
    // Five more would pass the limit: refused, and nothing moved.
    let held = (c.mine_of(alice), shares_of(&c, alice), c.s.forward.clone());
    assert_eq!(
        by_key(&mut c, alice, open(Side::Sell, 5 * MINE, 0)),
        Some(Refusal::OverLimit)
    );
    assert_eq!(
        held,
        (c.mine_of(alice), shares_of(&c, alice), c.s.forward.clone())
    );
    assert_eq!(c.s.keys[&alice].get(&key()).unwrap().spent, 6 * MINE);
    // A close moves nothing out of the account, but at a bad price it gives the account's MINE
    // to whoever is on the other side: it counts what the shares are worth, about six MINE,
    // and that is over what is left of the limit.
    let worth = c.s.forward_worth(Side::Buy, shares);
    assert!(worth > 59 * MINE / 10 && worth < 6 * MINE, "{worth}");
    assert_eq!(
        by_key(&mut c, alice, close(Side::Buy, shares, 0)),
        Some(Refusal::OverLimit)
    );
    // Four MINE is inside it, exactly: one unit more is not.
    assert_eq!(
        by_key(&mut c, alice, open(Side::Buy, 4 * MINE + 1, 0)),
        Some(Refusal::OverLimit)
    );
    assert_eq!(by_key(&mut c, alice, open(Side::Buy, 4 * MINE, 0)), None);
    // The next day of the key the close passes, and taking what is owed is always free.
    while !(c.s.height + 1).is_multiple_of(12) {
        c.block(vec![]);
    }
    let (shares, _) = shares_of(&c, alice);
    assert_eq!(by_key(&mut c, alice, close(Side::Buy, shares / 2, 0)), None);
    assert_eq!(by_key(&mut c, alice, TxBody::FwdClaim), None);
    // A key without the trade scope does none of it.
    c.run(alice, grant(PLAY, 10 * MINE, c.s.height + 500));
    for body in [
        open(Side::Buy, MINE, 0),
        close(Side::Buy, 1, 0),
        TxBody::FwdClaim,
    ] {
        assert_eq!(by_key(&mut c, alice, body), Some(Refusal::OutOfScope));
    }
}

#[test]
fn a_close_by_a_session_key_counts_the_shares_at_the_better_of_the_pools_price_and_the_last_days() {
    let mut c = chain(staged(), true);
    c.run(u(1), open(Side::Buy, 1_000 * MINE, 0));
    let (shares, _) = shares_of(&c, u(1));
    let day = c.s.forward.day;
    to_day(&mut c, day + 1);
    let fair = c.s.forward_worth(Side::Buy, shares);
    // Someone sells the price down toward the floor inside the day: at the pool's price the
    // shares now look cheap.
    c.run(u(2), open(Side::Sell, 500_000 * MINE, 0));
    let f = &c.s.forward;
    let cheap = forward::worth(Side::Buy, shares, f.set, f.floor, c.s.forward_price());
    assert!(cheap < fair * 2 / 3, "{cheap} {fair}");
    // The count is still what they were worth at the last day's price: moving the pool for a
    // block does not let a thief's key close more of them inside its limit.
    let f = &c.s.forward;
    let at_last_day = forward::worth(Side::Buy, shares, f.set, f.floor, *f.prices.last().unwrap());
    assert_eq!(c.s.forward_worth(Side::Buy, shares), at_last_day);
    assert!(at_last_day > fair / 1_000 * 995 && at_last_day <= fair);
    // And for Sell shares the same, the other way round: buying the price up for a block does
    // not make them count for less than they were worth at the last day's price.
    let mut c = chain(staged(), true);
    c.run(u(3), open(Side::Sell, 1_000 * MINE, 0));
    let (_, sold) = shares_of(&c, u(3));
    let day = c.s.forward.day;
    to_day(&mut c, day + 1);
    let f = &c.s.forward;
    let at_last_day = forward::worth(Side::Sell, sold, f.set, f.floor, *f.prices.last().unwrap());
    c.run(u(4), open(Side::Buy, 900_000 * MINE, 0));
    assert_eq!(c.s.forward_worth(Side::Sell, sold), at_last_day);
    let f = &c.s.forward;
    assert!(
        forward::worth(Side::Sell, sold, f.set, f.floor, c.s.forward_price()) < at_last_day / 2
    );
}

// ---- The review of 2026-11-13: each finding with the test that holds its fix ----

#[test]
fn a_position_that_held_only_sell_shares_through_a_step_is_owed_nothing_for_buy_shares_it_opens_after(
) {
    // C1, as the review reproduced it: a 0.2 MINE Sell before the step, a 100,000 MINE Buy
    // after it, a claim. The Sell-only position was owed nothing and kept the old set; the Buy
    // shares it then opened were paid the step out of what the honest buyer was owed, and the
    // buyer's own claim stopped the kernel.
    let (mut c, shares) = pushed();
    let (alice, mallory) = (u(1), u(3));
    c.run(mallory, open(Side::Sell, MINE / 5, 0));
    to_step(&mut c);
    let f = c.s.forward.clone();
    let between = SET - f.set;
    assert_eq!(f.owed, shares * between);
    assert_eq!(c.s.positions[&mallory].set, SET);
    c.run(mallory, open(Side::Buy, 100_000 * MINE, 0));
    // The position left the trade at the contract's set, with Buy shares that are owed nothing.
    let pos = c.s.positions[&mallory];
    assert!(pos.buy > 0 && pos.sell == 0);
    assert_eq!(pos.set, f.set);
    assert_eq!(c.s.forward.owed, shares * between);
    let before = c.mine_of(mallory);
    let fx = c.run(mallory, TxBody::FwdClaim);
    assert_eq!(fx, vec![]);
    assert_eq!(c.mine_of(mallory), before);
    // The honest buyer is paid what the step owed it, to the unit, and nothing stops.
    let before = c.mine_of(alice);
    c.run(alice, TxBody::FwdClaim);
    assert_eq!(c.mine_of(alice), before + shares * between);
    assert_eq!(c.s.forward.owed, 0);
}

#[test]
fn the_same_with_a_small_buy_after_the_step_stops_nothing() {
    // C1's variant: a 0.2 MINE Sell before the step, a 1 MINE Buy after, a claim. It stopped
    // the kernel outright.
    let (mut c, shares) = pushed();
    let (alice, mallory) = (u(1), u(3));
    c.run(mallory, open(Side::Sell, MINE / 5, 0));
    to_step(&mut c);
    let owed = c.s.forward.owed;
    c.run(mallory, open(Side::Buy, MINE, 0));
    let before = c.mine_of(mallory);
    c.run(mallory, TxBody::FwdClaim);
    assert_eq!((c.mine_of(mallory), c.s.forward.owed), (before, owed));
    c.run(alice, TxBody::FwdClaim);
    assert_eq!(c.s.forward.owed, 0);
    assert_eq!(shares_of(&c, alice), (shares, 0));
    // And a Sell-only position that is merely claimed after a step is brought to the set too.
    let (mut c, _) = pushed();
    c.run(mallory, open(Side::Sell, MINE / 5, 0));
    to_step(&mut c);
    c.run(mallory, TxBody::FwdClaim);
    assert_eq!(c.s.positions[&mallory].set, c.s.forward.set);
}

/// One block on a state as it is, with no check of the invariants: for states made wrong by hand.
fn raw(s: &State, items: Vec<mine_kernel::Item>, dt: u64) -> (State, Vec<Effect>) {
    mine_kernel::testkit::step_unchecked(
        s,
        &mine_kernel::BlockInputs {
            height: s.height + 1,
            time_ms: s.time_ms + dt,
            beacon: None,
            seed: [0; 32],
            items,
        },
    )
}

#[test]
fn a_sum_that_would_go_below_nothing_refuses_its_transaction_and_undoes_it_and_no_validator_stops()
{
    // A state made wrong by hand: the forward owes accounts one unit less than the positions
    // say. Before the guard the buyer's claim stopped the kernel at that subtraction.
    let (mut c, shares) = pushed();
    let alice = u(1);
    to_step(&mut c);
    let mut wrong = c.s.clone();
    wrong.forward.owed -= 1;
    wrong.forward.pot -= 1;
    let claim = c.tx(alice, TxBody::FwdClaim);
    let (after, fx) = raw(&wrong, vec![claim], 0);
    assert_eq!(
        fx,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::FwdFault
        }]
    );
    // Everything the claim had changed was put back: the position, the account's MINE, the
    // forward. Only the nonce and the allowance moved, as for any refusal.
    assert_eq!(after.forward, wrong.forward);
    assert_eq!(after.positions, wrong.positions);
    assert_eq!(after.accounts[&alice].mine, wrong.accounts[&alice].mine);
    assert_eq!(
        after.accounts[&alice].nonce,
        wrong.accounts[&alice].nonce + 1
    );
    // The same for a trade and a close on that state: refused whole, nothing moved.
    for body in [
        open(Side::Buy, 10 * MINE, 0),
        close(Side::Buy, shares / 2, 0),
    ] {
        let item = c.tx(alice, body);
        let (after, fx) = raw(&wrong, vec![item], 0);
        assert!(
            matches!(
                fx[..],
                [Effect::Refused {
                    why: Refusal::FwdFault,
                    ..
                }]
            ),
            "{fx:?}"
        );
        assert_eq!(
            (after.forward, after.positions),
            (wrong.forward.clone(), wrong.positions.clone())
        );
    }
    // A trade that would leave an invariant broken is refused the same way: here the pot does
    // not match the sets, so no trade can end sound.
    let mut wrong = c.s.clone();
    wrong.forward.pot += 5;
    wrong.rule[RuleAccount::MarketReserve.index()] -= 5;
    let item = c.tx(u(2), open(Side::Sell, 10 * MINE, 0));
    let (after, fx) = raw(&wrong, vec![item], 0);
    assert!(
        matches!(
            fx[..],
            [Effect::Refused {
                why: Refusal::FwdFault,
                ..
            }]
        ),
        "{fx:?}"
    );
    assert_eq!(after.forward, wrong.forward);
}

#[test]
fn a_part_of_the_forwards_clock_that_cannot_be_carried_out_is_left_as_it_was_and_the_block_goes_on()
{
    // A pot made too small by hand: the settlement's subtraction would go below nothing.
    let (c, _, _) = held_to_expiry();
    let mut wrong = c.s.clone();
    let short = wrong.forward.pot - 1_000 * MINE;
    wrong.forward.pot -= short;
    let p = wrong.params.clone();
    let dt = p.genesis_ms + (wrong.forward.opened_day + 35) * p.forward.day_ms - wrong.time_ms;
    let transfer_item = c.tx(u(4), transfer(u(5), MINE));
    let (after, fx) = raw(&wrong, vec![transfer_item], dt);
    // The day's close is reported as not carried out; the contract is as it was, still open;
    // and the block's own transaction went through.
    assert!(fx.contains(&Effect::FwdFaulted { part: 1 }), "{fx:?}");
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(after.forward, wrong.forward);
    assert_eq!(after.height, wrong.height + 1);
    assert_eq!(
        after.accounts[&u(5)].mine,
        wrong.accounts[&u(5)].mine + MINE
    );
}

#[test]
fn a_trader_around_a_review_of_the_depth_is_not_paid_by_the_maker() {
    // H1: the maker added depth, whole, at whatever price the last block left, at a moment
    // known in advance. Opening in the last block before and closing in the first after was
    // paid by the maker: +1,646 MINE on 100,000 pushed, +73,427 on 1,000,000, +239,979 on
    // 20,000,000. Now the maker adds a slice a block and only near the last day's price.
    for (pushed, blocks) in [
        (100_000u128, 1u32),
        (1_000_000, 1),
        (20_000_000, 1),
        (100_000, 120),
        (15_000, 120),
        (1_500, 120),
    ] {
        for side in [Side::Buy, Side::Sell] {
            let mut p = staged();
            p.forward.life_days = 200;
            p.forward.trade_cap_bps = 0;
            let mut c = chain(p, true);
            let eve = u(1);
            c.s.rule[RuleAccount::Team.index()] -= 20 * M;
            c.s.accounts.get_mut(&eve).unwrap().mine += 20 * M;
            // The schedule will ask for two million more at day 30.
            fill_mined(&mut c);
            let opened = c.s.forward.opened_day;
            to_day(&mut c, opened + 29);
            let p = c.s.params.clone();
            let before = c.mine_of(eve);
            let item = c.tx(eve, open(side, pushed * MINE, 0));
            c.at(
                p.genesis_ms + (opened + 30) * p.forward.day_ms - 1,
                None,
                vec![item],
            );
            to_day(&mut c, opened + 30);
            for _ in 1..blocks {
                c.block(vec![]);
            }
            let (buy, sell) = shares_of(&c, eve);
            c.run(eve, close(side, buy + sell, 0));
            let after = c.mine_of(eve);
            let result = (after as i128 - before as i128) as f64 / MINE as f64;
            println!("around the depth's review: {side:?} {pushed} MINE, closed after {blocks} blocks: {result:+.1} MINE");
            assert!(
                after < before,
                "{side:?} {pushed} over {blocks} blocks: {result}"
            );
            // Closed in the next block it lost both fees and more: the maker added nothing.
            if blocks == 1 {
                assert!(before - after > pushed * MINE / 250, "{side:?} {pushed}");
            }
        }
    }
}

#[test]
fn a_trader_around_a_step_of_the_floor_is_not_paid_by_the_maker() {
    // H1, at a step: the pool was made again at the price the last block left, with the
    // schedule's whole depth. Now a step waits for a price near the last day's and the pool is
    // made again with the MINE it had.
    for pushed in [20_000u128, 100_000, 1_000_000] {
        for side in [Side::Buy, Side::Sell] {
            let (mut c, _) = super_pushed();
            let eve = u(2);
            let opened = c.s.forward.opened_day;
            for day in 1..=58 {
                to_day(&mut c, opened + day);
            }
            let p = c.s.params.clone();
            let before = c.mine_of(eve);
            let item = c.tx(eve, open(side, pushed * MINE, 0));
            c.at(
                p.genesis_ms + (opened + 59) * p.forward.day_ms - 1,
                None,
                vec![item],
            );
            to_day(&mut c, opened + 59);
            let (buy, sell) = shares_of(&c, eve);
            c.run(eve, close(side, buy + sell, 0));
            let after = c.mine_of(eve);
            let result = (after as i128 - before as i128) as f64 / MINE as f64;
            println!("around a step: {side:?} {pushed} MINE: {result:+.1} MINE");
            assert!(after < before, "{side:?} {pushed}: {result}");
        }
    }
}

/// `pushed`, with a second account rich enough to push the price itself.
fn super_pushed() -> (Chain, Amount) {
    let (mut c, shares) = pushed();
    c.s.rule[RuleAccount::Investors.index()] -= 2 * M;
    c.s.accounts.get_mut(&u(2)).unwrap().mine += 2 * M;
    (c, shares)
}

#[test]
fn a_session_key_trades_the_forward_at_a_price_far_from_the_last_days() {
    // The key's daily limit and scope still bind; its price does not (the 2% band of decision
    // 122 was removed by the owner on 2026-11-16).
    use mine_kernel::keys::TRADE;
    let mut c = chain(staged(), true);
    let alice = u(1);
    c.run(alice, grant(TRADE, 1_000_000 * MINE, c.s.height + 5_000));
    let day = c.s.forward.day;
    to_day(&mut c, day + 1);
    let reference = c.s.forward_reference();
    assert_eq!(reference, 1_000_000_000);
    assert_eq!(by_key(&mut c, alice, open(Side::Buy, 100 * MINE, 0)), None);
    // Bob pushes the price 10%. The key's trades would be made about 10% from the last day's
    // price: they are taken, on either side, and a close of what it holds is taken too.
    c.run(u(2), open(Side::Buy, 100_000 * MINE, 0));
    for body in [
        open(Side::Buy, 1_000 * MINE, 0),
        open(Side::Sell, 1_000 * MINE, 0),
    ] {
        assert_eq!(by_key(&mut c, alice, body), None);
    }
    let (buy, sell) = shares_of(&c, alice);
    let (side, shares) = if buy > 0 {
        (Side::Buy, buy)
    } else {
        (Side::Sell, sell)
    };
    assert!(shares > 0);
    assert_eq!(by_key(&mut c, alice, close(side, shares, 0)), None);
    // A large trade from a fair price is bound by its own price no more: 100,000 MINE, about
    // 5% from the reference, is taken.
    let mut fair = chain(staged(), true);
    fair.run(alice, grant(TRADE, 1_000_000 * MINE, fair.s.height + 5_000));
    assert_eq!(
        by_key(&mut fair, alice, open(Side::Buy, 100_000 * MINE, 0)),
        None
    );
}

#[test]
fn the_last_of_a_position_under_the_least_a_trade_may_be_is_closed_and_is_not_a_price() {
    // L1.
    let mut c = chain(real(), true);
    c.run(u(1), open(Side::Buy, 100 * MINE, 0));
    let (shares, _) = shares_of(&c, u(1));
    c.run(u(1), close(Side::Buy, shares - 1_000, 0));
    let sums = (c.s.forward.day_units, c.s.forward.day_mine);
    c.run(u(1), close(Side::Buy, 1_000, 0));
    assert!(!c.s.positions.contains_key(&u(1)));
    assert_eq!((c.s.forward.day_units, c.s.forward.day_mine), sums);
}

#[test]
fn no_contract_is_listed_while_the_maker_can_make_no_pool_and_the_listing_is_tried_again() {
    // L3.
    // A maker that may put nothing into a pool: its part of what it holds is set to none.
    let (mut c, _, _) = held_to_expiry();
    let opened = c.s.forward.opened_day;
    c.s.params.forward.depth_least = 50 * M;
    c.s.params.forward.depth_most = 50 * M;
    c.s.params.forward.maker_most_bps = 0;
    let fx = to_day(&mut c, opened + 35);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::FwdSettled { contract: 1, .. })));
    assert!(!fx.iter().any(|e| matches!(e, Effect::FwdListed { .. })));
    let f = &c.s.forward;
    assert_eq!(
        (f.contract, f.open, f.pool_buy, f.sets, f.pot),
        (1, false, 0, 0, 0)
    );
    c.refuse_tx(u(3), open(Side::Buy, MINE, 0), Refusal::FwdShut);
    // Positions of the settled contract are paid all the same.
    c.run(u(1), TxBody::FwdClaim);
    // The day the maker can make a pool again, the next contract is listed at the last
    // settlement's price.
    c.s.params.forward.maker_most_bps = 4_000;
    c.s.params.forward.depth_least = M;
    let fx = to_day(&mut c, opened + 36);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::FwdListed { contract: 2, .. })),
        "{fx:?}"
    );
    assert_eq!(c.s.forward.floor, c.s.forward.last_price / 2);
}

#[test]
fn anyone_may_have_the_forward_pay_an_account_what_it_owes_it_into_its_own_balance() {
    // L4: a settled contract's record does not wait for ever on a holder who does not come
    // back. Nothing can be taken by it: the MINE goes to the holder.
    let (mut c, alice_shares, _) = held_to_expiry();
    let opened = c.s.forward.opened_day;
    to_day(&mut c, opened + 35);
    let record = c.s.settled[&1];
    let (alice, bob, stranger) = (u(1), u(2), u(7));
    let before = (c.mine_of(alice), c.mine_of(stranger));
    let fx = c.run(stranger, TxBody::FwdPayOut { account: alice });
    let paid = buy_pay(alice_shares, SET, FLOOR, record.price);
    assert_eq!(
        fx,
        vec![Effect::FwdPaid {
            account: alice,
            mine: paid
        }]
    );
    assert_eq!(
        (c.mine_of(alice), c.mine_of(stranger)),
        (before.0 + paid, before.1)
    );
    c.refuse_tx(
        stranger,
        TxBody::FwdPayOut { account: alice },
        Refusal::FwdNoPosition,
    );
    c.run(stranger, TxBody::FwdPayOut { account: bob });
    assert!(c.s.settled.is_empty() && c.s.positions.is_empty());
}

#[test]
fn what_an_old_contract_owes_is_paid_with_its_effect_when_the_account_next_trades() {
    let (mut c, _, bob_shares) = held_to_expiry();
    let opened = c.s.forward.opened_day;
    to_day(&mut c, opened + 35);
    let record = c.s.settled[&1];
    let fx = c.run(u(2), open(Side::Buy, 10 * MINE, 0));
    assert_eq!(
        fx[0],
        Effect::FwdPaid {
            account: u(2),
            mine: sell_pay(bob_shares, SET, FLOOR, record.price)
        }
    );
    assert!(matches!(fx[1], Effect::FwdTraded { .. }));
}

#[test]
fn the_banks_block_with_no_trade_does_not_count_as_its_trade() {
    let mut c = chain(real(), false);
    // A bank with nothing makes no trade in its block, and the height of its last trade stays.
    let had = core::mem::take(&mut c.s.forward.bank.mine);
    c.s.rule[RuleAccount::MarketReserve.index()] += had;
    let fx = next_period(&mut c, drawn(1, 3));
    assert_eq!(bank_trades(&fx), 0);
    assert_eq!(c.s.forward.bank.traded, 0);
    assert!(
        !c.s.forward.bank.busy
            || c.s.forward.bank
                == mine_kernel::FwdBank {
                    busy: true,
                    ..Default::default()
                }
    );
}

#[test]
fn the_first_contracts_life_begins_when_the_network_does() {
    // A test network's genesis sits hours before its start, and the forward's days are counted
    // from genesis: its first block would close thirty days at once and shorten the contract.
    let mut p = staged();
    p.forward.day_ms = 600_000;
    p.forward.life_days = 432;
    p.forward.open_ms = GENESIS_MS + 5 * HOUR;
    let mut c = Chain::new(p);
    // Blocks before the start close no day and make no trade of the bank's.
    let fx = seeded(&mut c, 3 * HOUR, drawn(1, 3), vec![]);
    assert_eq!(fx, vec![]);
    assert_eq!(
        (
            c.s.forward.opened_day,
            c.s.forward.day,
            c.s.forward.prices.len()
        ),
        (0, 0, 0)
    );
    // The first block at the start: the contract's life begins on that day, whole.
    let fx = seeded(&mut c, 2 * HOUR, [0; 32], vec![]);
    assert_eq!(fx, vec![]);
    let f = &c.s.forward;
    assert_eq!((f.opened_day, f.day, f.prices.len()), (30, 30, 0));
    assert_eq!(c.s.forward_days_left(), 432);
}

/// What a trader ends with who opens `pushed` MINE in the last block before day `at` of a
/// contract, lets `blocks` blocks pass after the day's first, and closes: its result in MINE.
fn around(mut c: Chain, eve: AccountId, side: Side, pushed: Amount, at: u64, blocks: u32) -> f64 {
    let opened = c.s.forward.opened_day;
    let p = c.s.params.clone();
    let before = c.mine_of(eve);
    let item = c.tx(eve, open(side, pushed, 0));
    c.at(
        p.genesis_ms + (opened + at) * p.forward.day_ms - 1,
        None,
        vec![item],
    );
    to_day(&mut c, opened + at);
    for _ in 1..blocks {
        c.block(vec![]);
    }
    let (buy, sell) = shares_of(&c, eve);
    c.run(eve, close(side, buy + sell, 0));
    (c.mine_of(eve) as i128 - before as i128) as f64 / MINE as f64
}

#[test]
fn no_size_of_push_around_a_review_or_a_step_ends_ahead() {
    // Every size from a thousand MINE to two million, each side, closed at once and after the
    // maker has added everything it was asked for.
    let sizes: Vec<Amount> = (1..=40)
        .map(|n| n * 1_000)
        .chain([60_000, 100_000, 300_000, 2_000_000])
        .collect();
    let review = || {
        let mut p = staged();
        p.forward.life_days = 200;
        p.forward.trade_cap_bps = 0;
        let mut c = chain(p, true);
        c.s.rule[RuleAccount::Investors.index()] -= 2 * M;
        c.s.accounts.get_mut(&u(1)).unwrap().mine += 2 * M;
        fill_mined(&mut c);
        let opened = c.s.forward.opened_day;
        to_day(&mut c, opened + 29);
        c
    };
    let step = || {
        let (mut c, _) = super_pushed();
        c.s.params.forward.trade_cap_bps = 0;
        let opened = c.s.forward.opened_day;
        for day in 1..=58 {
            to_day(&mut c, opened + day);
        }
        c
    };
    let (review, step) = (review(), step());
    let mut best = (f64::MIN, String::new());
    for size in &sizes {
        for side in [Side::Buy, Side::Sell] {
            for blocks in [1, 120] {
                let cases = [
                    (
                        "review",
                        around(review.clone(), u(1), side, size * MINE, 30, blocks),
                    ),
                    (
                        "step",
                        around(step.clone(), u(2), side, size * MINE, 59, blocks),
                    ),
                ];
                for (name, result) in cases {
                    if result > best.0 {
                        best = (
                            result,
                            format!("{name} {side:?} {size} over {blocks} blocks"),
                        );
                    }
                }
            }
        }
    }
    println!(
        "the best result of any push around a review or a step: {:+.2} MINE ({})",
        best.0, best.1
    );
    assert!(best.0 < 0.0, "{best:?}");
}
