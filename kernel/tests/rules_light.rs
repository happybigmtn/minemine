//! Light left for the day's close (`src/hearth.rs`, `share`; `docs/build/SOCIAL-LAYER.md`):
//! `HearthLeave` gifts wait in the pool and each close shares them over the accounts whose tally
//! of that day was truly against the house — weighted by the day's EDGE, capped at each
//! account's `due`, the same bound a take has. The farming case: hedged pairs and many accounts
//! leaving and sharing light lose in expectation, exactly as they do taking from the Hearth.

mod common;

use common::*;
use mine_kernel::hearth::{self, due, light_cap};
use mine_kernel::{
    AccountId, Amount, Effect, GameId, Item, Params, Refusal, TableInput, TxBody, MINE,
};

const ROULETTE: GameId = GameId(100);

fn house_for(players: u8) -> Chain {
    let mut p: Params = settled();
    p.house.allocation = 10_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    let list: Vec<(AccountId, u32)> = (1..=players).map(|n| (u(n), 1)).collect();
    c.fund(&list);
    c
}

/// A house in the top tier from the start: the equity is never under a tier edge and the floor
/// is zero, so a close's whole staker share is the holders' — every MINE the house earns on a
/// group comes back to the group through EDGE while its units stand.
fn top_tier(funds: &[(u8, u32)]) -> Chain {
    let mut p: Params = settled();
    p.house.allocation = 10_000_000 * MINE;
    p.house.tier2_from = 0;
    p.house.tier3_from = 0;
    p.house.floor = 0;
    let mut c = Chain::new(p);
    c.open_tables();
    let list: Vec<(AccountId, u32)> = funds.iter().map(|&(n, m)| (u(n), m)).collect();
    c.fund(&list);
    c
}

/// A book of `stake` on an even chance of the American wheel: C is 1/19 of the stake.
fn even(round: u64, stake: Amount) -> TxBody {
    let whole = stake / 19;
    let rest = stake % 19;
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost: whole,
        cost_frac: rest * mine_kernel::house::SCALE / 19,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

fn settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

fn leave(c: &Chain, who: AccountId, amount: Amount) -> Item {
    c.tx(who, TxBody::HearthLeave { amount })
}

/// One losing even book of `stake`, returned `returned`; then the day closes and its effects are
/// the answer.
fn play_and_close(c: &mut Chain, who: AccountId, stake: Amount, returned: Amount) -> Vec<Effect> {
    let r = c.s.house.next_round;
    c.run(who, even(r, stake));
    c.ok(vec![settle(r, returned)]);
    c.goto(c.s.day + 1, 0, vec![])
}

#[test]
fn leaving_light_is_a_gift_that_waits_for_the_close() {
    let mut c = house_for(2);
    c.refuse_tx(u(1), TxBody::HearthLeave { amount: 0 }, Refusal::ZeroAmount);
    let before = c.mine_of(u(1));
    let fx = c.ok(vec![leave(&c, u(1), 5 * MINE)]);
    assert_eq!(c.mine_of(u(1)), before - 5 * MINE);
    assert_eq!(
        (c.s.hearth.left, c.s.hearth.left_given, c.s.hearth.left_paid),
        (5 * MINE, 5 * MINE, 0)
    );
    // The take pool is untouched: a leave cannot be taken early.
    assert_eq!(c.s.hearth.balance, 0);
    assert!(fx.contains(&Effect::HearthLeft {
        account: u(1),
        amount: 5 * MINE
    }));
    // A day with no one down shares nothing: the light waits.
    c.goto(c.s.day + 1, 0, vec![]);
    assert_eq!(c.s.hearth.left, 5 * MINE);
}

#[test]
fn the_close_shares_the_light_over_the_days_real_losses_capped_at_the_due() {
    let mut c = house_for(3);
    c.ok(vec![leave(&c, u(3), 100 * MINE)]);
    let before1 = c.mine_of(u(1));
    // u(1) loses 38 on C 2: its due is min(2, 36) = 2 — paid its due, never its loss.
    let fx = play_and_close(&mut c, u(1), 38 * MINE, 0);
    assert!(fx.contains(&Effect::HearthShared {
        day: c.s.day - 1,
        account: u(1),
        amount: 2 * MINE,
        edge: 2 * MINE
    }));
    assert_eq!(c.mine_of(u(1)), before1 - 38 * MINE + 2 * MINE);
    assert_eq!(c.s.hearth.left, 98 * MINE);
    // Next day u(2) loses 19 on C 1: due 1, paid 1.
    let before2 = c.mine_of(u(2));
    let fx = play_and_close(&mut c, u(2), 19 * MINE, 0);
    assert!(fx.contains(&Effect::HearthShared {
        day: c.s.day - 1,
        account: u(2),
        amount: MINE,
        edge: MINE
    }));
    assert_eq!(c.mine_of(u(2)), before2 - 19 * MINE + MINE);
    assert_eq!(c.s.hearth.left_paid, 3 * MINE);
}

#[test]
fn a_day_of_books_that_loses_exactly_its_c_shares_nothing() {
    // The cover: 1 MINE on each of the 38 pockets returns 36 on every pocket, so the loss is
    // always exactly C (2 MINE). Whatever the pool, it qualifies for nothing.
    let mut c = house_for(3);
    c.ok(vec![leave(&c, u(3), 200 * MINE)]);
    let straight = |round: u64, stake: Amount, pockets: u128| TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit: 0,
        cost: stake / 19,
        cost_frac: (stake % 19) * mine_kernel::house::SCALE / 19,
        long: pockets == 1,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    let before = c.mine_of(u(1));
    let r = c.s.house.next_round;
    c.run(u(1), straight(r, 38 * MINE, 38));
    c.ok(vec![settle(r, 36 * MINE)]);
    let t = hearth::today(&c.s, &u(1));
    assert_eq!((t.staked - t.returned, t.cost), (2 * MINE, 2 * MINE));
    assert_eq!(light_cap(&t), 0);
    c.goto(c.s.day + 1, 0, vec![]);
    assert_eq!(c.mine_of(u(1)), before - 38 * MINE + 36 * MINE);
    assert_eq!(c.s.hearth.left, 200 * MINE);
    assert_eq!(c.s.hearth.left_paid, 0);
}

#[test]
fn a_shallow_pool_is_shared_by_weight_and_no_one_passes_their_due() {
    // Two losers the same day, pool 3 smaller than dues 2 and 1: shares go by EDGE weight,
    // each at most its due, and conservation holds exactly.
    let mut c = house_for(4);
    c.ok(vec![leave(&c, u(4), 3 * MINE)]);
    let before1 = c.mine_of(u(1));
    let before2 = c.mine_of(u(2));
    let r1 = c.s.house.next_round;
    let r2 = r1 + 1;
    c.ok(c.txs(&[(u(1), even(r1, 38 * MINE)), (u(2), even(r2, 19 * MINE))]));
    c.ok(vec![settle(r1, 0), settle(r2, 0)]);
    let fx = c.goto(c.s.day + 1, 0, vec![]);
    let paid = |who: AccountId| {
        fx.iter()
            .find_map(|e| match e {
                Effect::HearthShared {
                    account, amount, ..
                } if *account == who => Some(*amount),
                _ => None,
            })
            .unwrap_or(0)
    };
    let (p1, p2) = (paid(u(1)), paid(u(2)));
    assert!(p1 <= 2 * MINE && p2 <= MINE);
    assert_eq!(p1 + p2, 3 * MINE);
    // Weight 2 against 1: the bigger day's EDGE earns the bigger share.
    assert!(p1 >= p2);
    assert_eq!(c.mine_of(u(1)), before1 - 38 * MINE + p1);
    assert_eq!(c.mine_of(u(2)), before2 - 19 * MINE + p2);
    assert_eq!(c.s.hearth.left, 0);
    assert_eq!(c.s.hearth.left_paid, 3 * MINE);
    // The account that did not play shares nothing.
    assert!(!fx.iter().any(|e| matches!(
        e,
        Effect::HearthShared { account, .. } if *account == u(3) || *account == u(4)
    )));
}

#[test]
fn a_take_and_a_share_together_stay_within_the_due() {
    // u(1) loses 38 on C 2: due 2. It takes all of it, and the close's share finds nothing left
    // — take and share together never pass the due.
    let mut c = house_for(3);
    c.ok(vec![leave(&c, u(3), 100 * MINE)]);
    c.ok(vec![c.tx(u(3), TxBody::HearthGive { amount: 100 * MINE })]);
    let r = c.s.house.next_round;
    c.run(u(1), even(r, 38 * MINE));
    c.ok(vec![settle(r, 0)]);
    let due = due(&hearth::today(&c.s, &u(1)));
    assert_eq!(due, 2 * MINE);
    c.ok(vec![c.tx(u(1), TxBody::HearthTake)]);
    assert_eq!(hearth::today(&c.s, &u(1)).taken, due);
    let fx = c.goto(c.s.day + 1, 0, vec![]);
    assert!(!fx.iter().any(|e| matches!(
        e,
        Effect::HearthShared { account, .. } if *account == u(1)
    )));
}

#[test]
fn farming_the_light_with_hedged_pairs_loses_exactly_as_the_hearth_does() {
    // Pairs of accounts, red against black on every spin, each day's losers sharing the pool at
    // the close: the cap is the take's own due, so over every pocket the group ends below where
    // it began — the same bound `rules_hearth` proves for takes.
    let accounts = 40u8;
    let mut c = house_for(accounts + 1);
    let giver = u(accounts + 1);
    c.ok(vec![leave(&c, giver, 200 * MINE)]);
    let group = |c: &Chain| (1..=accounts).map(|n| c.mine_of(u(n))).sum::<u128>();
    let start = group(&c);
    let stake = MINE;
    let mut seed: u64 = 0x5eed;
    let mut spin = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 38) as u8
    };
    let red = [
        1u8, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
    ];
    for _ in 0..5 {
        for _ in 0..40 {
            let p = spin();
            // Twenty pairs, one book each, all in one block; rounds numbered in order.
            let first = c.s.house.next_round;
            let mut items = Vec::new();
            for pair in 0..20u8 {
                items.push(c.tx(u(1 + 2 * pair), even(first + 2 * u64::from(pair), stake)));
                items.push(c.tx(
                    u(2 + 2 * pair),
                    even(first + 1 + 2 * u64::from(pair), stake),
                ));
            }
            c.ok(items);
            let is_red = red.contains(&p);
            let black = (1..=36).contains(&p) && !is_red;
            // The even bets: one side is "red" (first of each pair), the other "black". On 0 and
            // 00 both lose; on a red pocket red wins and black loses, and the reverse.
            let mut settles = Vec::new();
            for pair in 0..20u64 {
                let r_red = first + 2 * pair;
                let r_black = r_red + 1;
                let red_ret = if is_red { 2 * stake } else { 0 };
                let black_ret = if black { 2 * stake } else { 0 };
                settles.push(settle(r_red, red_ret));
                settles.push(settle(r_black, black_ret));
            }
            c.ok(settles);
        }
        // The day's close shares whatever light was left.
        c.goto(c.s.day + 1, 0, vec![]);
    }
    // The group ends below where it began: every share stayed inside its account's due, and a
    // due is paid only out of a loss beyond the expected cost.
    assert!(
        group(&c) < start,
        "the group ended at {} from {}",
        group(&c),
        start
    );
    // Conservation of the left pool: what was left is what was paid plus what waits.
    assert_eq!(
        c.s.hearth.left + c.s.hearth.left_paid,
        c.s.hearth.left_given
    );
}

#[test]
fn a_sybil_pairs_light_costs_the_days_edge_it_hands_back() {
    // The money path review's leave-light finding: two accounts, the only EDGE holders of a
    // top-tier house, bet opposite sides of an even book every day and the draw keeps landing on
    // the house's pockets — the pair loses its whole 76 daily, each account's due is its C of 2.
    // Uncancelled, the day's EDGE would bring the take back to them as the only holders, so the
    // light they collected stood on top of a full refund and the pair ended ahead. A share now
    // cancels the day's EDGE it hands back, the take's own rule: with no day's units left to
    // activate, every close finds less than `MIN_SHARING` eligible and keeps the staker share as
    // retained capital — the pair ends strictly below where it began, with light in the pool or
    // without.
    for light in [0, 400] {
        // Sixty minutes a sybil (about 1,500 MINE) covers 25 days of a 38-MINE book a day; two
        // for the giver's 400 of light.
        let mut c = top_tier(&[(1, 6), (2, 6), (3, 2)]);
        if light > 0 {
            c.ok(vec![leave(&c, u(3), light * MINE)]);
        }
        let pair = |c: &Chain| c.mine_of(u(1)) + c.mine_of(u(2));
        let start = pair(&c);
        let mut shared = Vec::new();
        for _ in 0..25 {
            let r1 = c.s.house.next_round;
            let r2 = r1 + 1;
            c.ok(c.txs(&[(u(1), even(r1, 38 * MINE)), (u(2), even(r2, 38 * MINE))]));
            c.ok(vec![settle(r1, 0), settle(r2, 0)]);
            let fx = c.goto(c.s.day + 1, 0, vec![]);
            shared.extend(fx.iter().filter_map(|e| match e {
                Effect::HearthShared { .. } => Some(e.clone()),
                _ => None,
            }));
        }
        for who in [u(1), u(2)] {
            c.block(vec![c.tx(who, TxBody::HouseClaim)]);
        }
        let end = pair(&c);
        assert!(
            end < start,
            "light {light}: the pair ended at {end} from {start}"
        );
        if light > 0 {
            // Each close shared each account its due of 2 MINE — and cancelled the whole day's
            // EDGE with it, so no close ever had the least eligible to pay: the earnings the
            // pair could not take back stayed in the house as retained capital.
            assert_eq!(shared.len(), 50);
            for e in &shared {
                let Effect::HearthShared { amount, edge, .. } = e else {
                    unreachable!()
                };
                assert_eq!((*amount, *edge), (2 * MINE, 2 * MINE));
            }
            assert_eq!(c.s.hearth.left_paid, 100 * MINE);
            assert!(c.s.house_edge[&u(1)].pending.is_empty());
            assert!(c.s.house.supply < mine_kernel::house::MIN_SHARING);
        }
    }
}
