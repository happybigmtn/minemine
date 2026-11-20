//! Jackpot pools (`docs/build/CASINO-SPEC.md`, Revision 4; `docs/build/HOUSE-API.md`, "Jackpot
//! pools"; `src/jackpot.rs`): a rule-bound account per game apart from the house, fed by a fixed
//! fraction of each bet that earns no EDGE, won by the must-hit rule `delta / (ceiling - pool)`,
//! paying only what it holds, and paid out by its published rule when its game ends. Every block
//! is checked against every invariant by `Chain::apply`, conservation over every pool included.

mod common;

use common::*;
use mine_kernel::jackpot::{self, BPS};
use mine_kernel::{
    AccountId, Amount, ChainInput, Effect, GameId, Item, JackpotDraw, Params, PoolEnd, PoolTerms,
    Refusal, TableInput, TxBody, MINE,
};

const ROULETTE: GameId = GameId(100);
const OTHER: GameId = GameId(101);

/// 1% feed, a fifth of it to the reserve, a ceiling of 50 MINE and a start of 5 MINE.
fn terms() -> PoolTerms {
    PoolTerms {
        feed_bps: 100,
        reserve_bps: 2_000,
        ceiling: 50 * MINE,
        start: 5 * MINE,
        end: PoolEnd::Draw,
    }
}

fn house() -> Chain {
    let mut p: Params = settled();
    p.house.allocation = 1_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=4).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    c
}

fn pool(game: GameId, terms: PoolTerms) -> Item {
    Item::Table(TableInput::HousePool { game, terms })
}

/// A book of `stake` at an even-money bet with C of 1/19, with its feed.
fn bet(round: u64, game: GameId, stake: Amount, feed: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost: stake / 19,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed,
    }
}

fn settle(round: u64, returned: Amount, jackpot: Option<JackpotDraw>) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot,
    })
}

fn draw(at: Amount, draw: u128) -> Option<JackpotDraw> {
    Some(JackpotDraw {
        at,
        draw,
        lit: false,
    })
}

fn balance(c: &Chain, game: GameId) -> Amount {
    c.s.house_pools[&game].balance
}

#[test]
fn a_pool_takes_its_terms_once_and_never_others() {
    let mut c = house();
    // Terms a pool may not have: no feed, a feed above a tenth, a reserve of everything, a start
    // at the ceiling, a roll into itself; and a game that is not a casino game.
    for bad in [
        PoolTerms {
            feed_bps: 0,
            ..terms()
        },
        PoolTerms {
            feed_bps: 1_001,
            ..terms()
        },
        PoolTerms {
            reserve_bps: 10_000,
            ..terms()
        },
        PoolTerms {
            start: 50 * MINE,
            ..terms()
        },
        PoolTerms {
            end: PoolEnd::Roll(ROULETTE),
            ..terms()
        },
    ] {
        c.refuse_item(pool(ROULETTE, bad), Refusal::HousePool);
    }
    c.refuse_item(pool(GameId(6), terms()), Refusal::HousePool);
    c.ok(vec![pool(ROULETTE, terms())]);
    // The same terms again change nothing; other terms are refused for good.
    c.ok(vec![pool(ROULETTE, terms())]);
    c.refuse_item(
        pool(
            ROULETTE,
            PoolTerms {
                feed_bps: 50,
                ..terms()
            },
        ),
        Refusal::HousePool,
    );
    assert_eq!(c.s.house_pools[&ROULETTE].terms, terms());
}

#[test]
fn a_feed_that_is_not_the_pools_exact_fraction_refuses_the_whole_book() {
    let mut c = house();
    // At a game with no pool a book feeds nothing.
    c.refuse_tx(
        u(1),
        bet(0, ROULETTE, 10 * MINE, MINE / 10),
        Refusal::HousePool,
    );
    c.ok(vec![pool(ROULETTE, terms())]);
    // At a game with one, exactly 1% of the stake: neither less, nor more, nor nothing.
    for wrong in [0, MINE / 10 - 1, MINE / 10 + 1, MINE] {
        c.refuse_tx(u(1), bet(0, ROULETTE, 10 * MINE, wrong), Refusal::HousePool);
    }
    let before = c.mine_of(u(1));
    c.run(u(1), bet(0, ROULETTE, 10 * MINE, MINE / 10));
    assert_eq!(c.mine_of(u(1)), before - 10 * MINE - MINE / 10);
    assert_eq!(c.s.house_rounds[&0].feed, MINE / 10);
    assert_eq!(jackpot::feed_of(&terms(), 10 * MINE), Some(MINE / 10));
    // A stake whose feed is not a whole number of units has no feed at all.
    assert_eq!(jackpot::feed_of(&terms(), 10 * MINE + 1), None);
}

#[test]
fn the_feed_is_not_the_houses_and_earns_no_edge() {
    let mut c = house();
    c.ok(vec![pool(ROULETTE, terms())]);
    let cash = c.s.house.cash;
    c.run(u(1), bet(0, ROULETTE, 19 * MINE, 19 * MINE / 100));
    // Lost: the stake is house cash, the feed is the pool's; EDGE is the stake's C alone.
    let fx = c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    assert_eq!(c.s.house.cash, cash + 19 * MINE);
    assert_eq!(c.s.house.day_won, 19 * MINE);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::HouseSettled { edge, jackpot: 0, .. } if *edge == MINE)));
    let p = &c.s.house_pools[&ROULETTE];
    // 0.19 MINE fed: 0.038 to the reserve, 0.152 to the pool on show.
    assert_eq!(
        (p.balance, p.reserve, p.fed),
        (152 * MINE / 1_000, 38 * MINE / 1_000, 19 * MINE / 100)
    );
    assert_eq!(
        jackpot::parts(&terms(), 19 * MINE / 100),
        (152 * MINE / 1_000, 38 * MINE / 1_000)
    );
}

#[test]
fn a_book_wins_with_chance_delta_over_the_gap_and_is_paid_from_the_pool_alone() {
    let mut c = house();
    c.ok(vec![pool(ROULETTE, terms())]);
    // A stake of 125 MINE feeds 1.25: 1 to the pool, 0.25 to the reserve.
    let stake = 125 * MINE;
    let feed = stake / 100;
    // The chance for the first book is 1 / 50: the draw is uniform below 50 MINE, a win below 1.
    let p = c.s.house_pools[&ROULETTE].clone();
    assert_eq!(jackpot::chance(&p, MINE), (MINE, 50 * MINE));
    assert_eq!(jackpot::draw_range(&p, MINE), Some(50 * MINE));
    c.run(u(1), bet(0, ROULETTE, stake, feed));
    c.ok(vec![settle(0, 0, draw(0, MINE))]);
    assert_eq!(balance(&c, ROULETTE), MINE);
    // A draw against another level of the pool, or outside the range, is refused whole.
    c.run(u(2), bet(1, ROULETTE, stake, feed));
    c.refuse_item(settle(1, 0, draw(0, 0)), Refusal::HousePool);
    c.refuse_item(settle(1, 0, draw(MINE, 49 * MINE)), Refusal::HousePool);
    c.refuse_item(settle(1, 0, None), Refusal::HousePool);
    // A draw below delta wins: the pool and the book's own part, with no house money in it.
    let cash = c.s.house.cash;
    let before = c.mine_of(u(2));
    let fx = c.ok(vec![settle(1, 0, draw(MINE, MINE - 1))]);
    assert_eq!(c.mine_of(u(2)), before + 2 * MINE);
    assert_eq!(c.s.house.cash, cash + stake);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::Jackpot { won, .. } if *won == 2 * MINE)));
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::HouseSettled { jackpot, .. } if *jackpot == 2 * MINE)));
    // The next pool starts from the reserve, at most 5 MINE: here the reserve's 0.5.
    let p = &c.s.house_pools[&ROULETTE];
    assert_eq!(
        (p.balance, p.reserve, p.wins, p.won),
        (MINE / 2, 0, 1, 2 * MINE)
    );
}

#[test]
fn the_win_is_certain_once_a_feed_reaches_the_gap() {
    let mut c = house();
    // A pool with a ceiling of 2 MINE and no reserve.
    let small = PoolTerms {
        ceiling: 2 * MINE,
        start: MINE,
        reserve_bps: 0,
        ..terms()
    };
    c.ok(vec![pool(OTHER, small)]);
    // A book whose feed reaches the gap wins with no draw needed.
    c.run(u(1), bet(0, OTHER, 200 * MINE, 2 * MINE));
    let p = c.s.house_pools[&OTHER].clone();
    assert_eq!(jackpot::chance(&p, 2 * MINE), (1, 1));
    assert_eq!(jackpot::draw_range(&p, 2 * MINE), None);
    let before = c.mine_of(u(1));
    c.ok(vec![settle(0, 0, draw(0, 0))]);
    assert_eq!(c.mine_of(u(1)), before + 2 * MINE);
    assert_eq!(c.s.house_pools[&OTHER].wins, 1);
}

#[test]
fn a_jackpot_may_pay_more_than_a_thousand_times_the_stake_from_the_pool_alone() {
    let mut c = house();
    let big = PoolTerms {
        ceiling: 200 * MINE,
        start: MINE,
        reserve_bps: 0,
        ..terms()
    };
    c.ok(vec![pool(ROULETTE, big)]);
    // Books of 100 MINE that push (their stake back) feed 1 MINE each and lose their draws.
    let mut round = 0;
    let feeders = [u(1), u(2), u(4)];
    while balance(&c, ROULETTE) < 150 * MINE {
        let who = feeders[round as usize % 3];
        c.run(who, bet(round, ROULETTE, 100 * MINE, MINE));
        let at = balance(&c, ROULETTE);
        c.ok(vec![settle(
            round,
            100 * MINE,
            draw(at, 200 * MINE - at - 1),
        )]);
        round += 1;
    }
    // A book of 0.1 MINE then wins 150 MINE and its own part: 1,500 times its stake. The house
    // pays none of it, and its limits never saw it.
    let at = balance(&c, ROULETTE);
    let open = c.s.house.open_profit;
    let cash = c.s.house.cash;
    c.run(u(3), bet(round, ROULETTE, MINE / 10, MINE / 1_000));
    assert_eq!(c.s.house.open_profit, open + MINE / 10);
    let before = c.mine_of(u(3));
    c.ok(vec![settle(round, 0, draw(at, 0))]);
    let won = c.mine_of(u(3)) - before;
    assert_eq!(won, at + MINE / 1_000);
    assert!(won > 1_000 * (MINE / 10));
    assert_eq!(c.s.house.cash, cash + MINE / 10);
}

#[test]
fn an_outcome_that_lights_the_pool_wins_it_outright() {
    let mut c = house();
    c.ok(vec![pool(ROULETTE, terms())]);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.run(u(2), bet(1, ROULETTE, 100 * MINE, MINE));
    let before = c.mine_of(u(2));
    let at = balance(&c, ROULETTE);
    c.ok(vec![settle(
        1,
        0,
        Some(JackpotDraw {
            at,
            draw: 49 * MINE,
            lit: true,
        }),
    )]);
    assert_eq!(c.mine_of(u(2)), before + at + 8 * MINE / 10);
}

#[test]
fn a_book_given_back_returns_its_feed_and_the_pool_is_untouched() {
    let mut c = house();
    c.ok(vec![pool(ROULETTE, terms())]);
    let before = c.mine_of(u(1));
    c.run(u(1), bet(0, ROULETTE, 10 * MINE, MINE / 10));
    c.ok(vec![Item::Table(TableInput::HouseReturn { round: 0 })]);
    assert_eq!(c.mine_of(u(1)), before);
    assert_eq!(c.s.house_pools[&ROULETTE].fed, 0);
}

#[test]
fn a_game_that_ends_pays_its_pool_to_its_last_players_by_draw() {
    let mut c = house();
    c.ok(vec![pool(ROULETTE, terms())]);
    // Accounts 1 and 2 feed 0.2 and 0.6 MINE to the pool on show, and lose their draws.
    c.run(u(1), bet(0, ROULETTE, 25 * MINE, 25 * MINE / 100));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.run(u(2), bet(1, ROULETTE, 75 * MINE, 75 * MINE / 100));
    c.ok(vec![settle(1, 0, draw(2 * MINE / 10, 48 * MINE))]);
    let end = |pick| {
        Item::Table(TableInput::HousePoolEnd {
            game: ROULETTE,
            pick,
        })
    };
    // Not while the game is on.
    c.refuse_item(end(0), Refusal::HousePool);
    c.run(u(3), bet(2, ROULETTE, 10 * MINE, MINE / 10));
    c.chain(ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    });
    // Not while one of its books is open.
    c.refuse_item(end(0), Refusal::HousePool);
    c.ok(vec![settle(2, 0, draw(8 * MINE / 10, 45 * MINE))]);
    let p = c.s.house_pools[&ROULETTE].clone();
    let total = p.balance + p.reserve;
    // The weights are what each fed the pool on show: 0.2, 0.6 and 0.08 MINE; a pick at or past
    // them is refused, and a pick in the second's span pays account 2.
    assert_eq!(jackpot::end_weight(&p), 88 * MINE / 100);
    c.refuse_item(end(jackpot::end_weight(&p)), Refusal::HousePool);
    let before = c.mine_of(u(2));
    let cash = c.s.house.cash;
    let fx = c.ok(vec![end(3 * MINE / 10)]);
    assert_eq!(c.mine_of(u(2)), before + total);
    assert_eq!(c.s.house.cash, cash);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::JackpotEnded { to: Some(w), .. } if *w == u(2))));
    let p = &c.s.house_pools[&ROULETTE];
    assert_eq!((p.balance, p.reserve, p.ended), (0, 0, total));
    // An empty pool has nothing to end.
    c.refuse_item(end(0), Refusal::HousePool);
}

#[test]
fn a_game_that_ends_may_roll_its_pool_into_another_games() {
    let mut c = house();
    c.ok(vec![
        pool(
            ROULETTE,
            PoolTerms {
                end: PoolEnd::Roll(OTHER),
                ..terms()
            },
        ),
        pool(OTHER, terms()),
    ]);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.chain(ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    });
    c.ok(vec![Item::Table(TableInput::HousePoolEnd {
        game: ROULETTE,
        pick: 0,
    })]);
    let other = &c.s.house_pools[&OTHER];
    assert_eq!((other.reserve, other.rolled_in), (MINE, MINE));
    assert_eq!(c.s.house_pools[&ROULETTE].ended, MINE);
}

#[test]
fn a_roll_into_a_game_with_no_pool_ends_by_a_final_draw_among_its_own_last_players() {
    // The review's first case: ROULETTE rolls into OTHER, which never gets a pool. It was due
    // and refused forever, its MINE locked; now it ends by the final draw among its own players.
    let mut c = house();
    c.ok(vec![pool(
        ROULETTE,
        PoolTerms {
            end: PoolEnd::Roll(OTHER),
            ..terms()
        },
    )]);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.chain(ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    });
    assert!(jackpot::may_end(&c.s, ROULETTE));
    assert_eq!(
        jackpot::end_route(&c.s, ROULETTE),
        Some(jackpot::EndRoute::Draw)
    );
    let end = |pick| {
        Item::Table(TableInput::HousePoolEnd {
            game: ROULETTE,
            pick,
        })
    };
    // A roll's pick is never read as a draw.
    c.refuse_item(end(jackpot::ROLL_PICK), Refusal::HousePool);
    let before = c.mine_of(u(1));
    let fx = c.ok(vec![end(0)]);
    assert_eq!(c.mine_of(u(1)), before + MINE);
    assert!(fx.iter().any(
        |e| matches!(e, Effect::JackpotEnded { to: Some(w), rolled: None, .. } if *w == u(1))
    ));
    let p = &c.s.house_pools[&ROULETTE];
    assert_eq!((p.balance, p.reserve, p.ended), (0, 0, MINE));
    assert!(!jackpot::may_end(&c.s, ROULETTE));
}

#[test]
fn a_roll_into_a_game_that_is_off_ends_by_draw_and_nothing_is_stranded() {
    // The review's second case: OTHER ended first, then ROULETTE ended and rolled into OTHER's
    // reserve, where nobody could ever draw it. A roll now goes only to a game that is on.
    let mut c = house();
    c.ok(vec![
        pool(
            ROULETTE,
            PoolTerms {
                end: PoolEnd::Roll(OTHER),
                ..terms()
            },
        ),
        pool(OTHER, terms()),
    ]);
    c.run(u(2), bet(0, OTHER, 100 * MINE, MINE));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.chain(ChainInput::HouseGame {
        game: OTHER,
        on: false,
    });
    c.ok(vec![Item::Table(TableInput::HousePoolEnd {
        game: OTHER,
        pick: 0,
    })]);
    c.run(u(1), bet(1, ROULETTE, 100 * MINE, MINE));
    c.ok(vec![settle(1, 0, draw(0, 49 * MINE))]);
    c.chain(ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    });
    assert_eq!(
        jackpot::end_route(&c.s, ROULETTE),
        Some(jackpot::EndRoute::Draw)
    );
    let before = c.mine_of(u(1));
    c.ok(vec![Item::Table(TableInput::HousePoolEnd {
        game: ROULETTE,
        pick: 0,
    })]);
    assert_eq!(c.mine_of(u(1)), before + MINE);
    let o = &c.s.house_pools[&OTHER];
    assert_eq!((o.balance, o.reserve, o.rolled_in), (0, 0, 0));
    assert!(!jackpot::may_end(&c.s, OTHER) && !jackpot::may_end(&c.s, ROULETTE));
}

#[test]
fn a_reserve_with_nobody_to_draw_is_kept_as_its_games_next_start_and_is_not_due() {
    // OTHER is on with no books when ROULETTE rolls 1 MINE into its reserve; then OTHER is
    // switched off. Nobody fed it, so there is no draw: the reserve stays, whole, not due, and
    // starts OTHER's next pool when it comes back.
    let mut c = house();
    c.ok(vec![
        pool(
            ROULETTE,
            PoolTerms {
                end: PoolEnd::Roll(OTHER),
                ..terms()
            },
        ),
        pool(OTHER, terms()),
    ]);
    c.run(u(1), bet(0, ROULETTE, 100 * MINE, MINE));
    c.ok(vec![settle(0, 0, draw(0, 49 * MINE))]);
    c.chain(ChainInput::HouseGame {
        game: ROULETTE,
        on: false,
    });
    assert_eq!(
        jackpot::end_route(&c.s, ROULETTE),
        Some(jackpot::EndRoute::Roll(OTHER))
    );
    c.ok(vec![Item::Table(TableInput::HousePoolEnd {
        game: ROULETTE,
        pick: jackpot::ROLL_PICK,
    })]);
    c.chain(ChainInput::HouseGame {
        game: OTHER,
        on: false,
    });
    let o = c.s.house_pools[&OTHER].clone();
    assert_eq!((o.reserve, o.last.len()), (MINE, 0));
    assert_eq!(jackpot::end_route(&c.s, OTHER), None);
    assert!(!jackpot::may_end(&c.s, OTHER));
    c.refuse_item(
        Item::Table(TableInput::HousePoolEnd {
            game: OTHER,
            pick: 0,
        }),
        Refusal::HousePool,
    );
    // Back on, its first book is played against the pool as it stands, the reserve behind it.
    c.chain(ChainInput::HouseGame {
        game: OTHER,
        on: true,
    });
    c.run(u(2), bet(1, OTHER, 100 * MINE, MINE));
    assert_eq!(c.s.house_pools[&OTHER].reserve, MINE);
}

/// The must-hit law, exactly: with a fixed part `delta` fed per book from a start S to a ceiling
/// M = S + n delta, the chance a cycle falls at its k-th book is 1/n for every k (the chances
/// telescope), so the winning level is uniform and the mean jackpot is (S + M + delta) / 2.
/// Worked in exact fractions over the kernel's own `jackpot::chance`.
#[test]
fn the_must_hit_rule_falls_uniformly_between_the_start_and_the_ceiling() {
    for (start, delta, n) in [(0u128, 1u128, 7u128), (500, 10, 450), (3, 2, 1000)] {
        let ceiling = start + n * delta;
        let mut p = mine_kernel::JackpotPool {
            terms: PoolTerms {
                feed_bps: 100,
                reserve_bps: 0,
                ceiling,
                start,
                end: PoolEnd::Draw,
            },
            balance: start,
            reserve: 0,
            fed: 0,
            rolled_in: 0,
            won: 0,
            ended: 0,
            wins: 0,
            last: vec![],
        };
        // Survival as an exact fraction num/den; every book's chance of falling must be 1/n.
        let (mut sn, mut sd) = (1u128, 1u128);
        let mut mean_num = 0u128;
        for k in 0..n {
            let (a, b) = jackpot::chance(&p, delta);
            // P(fall at k) = survival x a / b, which must be 1 / n.
            assert_eq!(sn * a * n, sd * b, "book {k} of {n}");
            mean_num += p.balance + delta;
            sn *= b - a;
            sd *= b;
            let g = gcd(sn, sd);
            (sn, sd) = (sn / g, sd / g);
            p.balance += delta;
        }
        assert_eq!(sn, 0, "the pool is certain to fall before its ceiling");
        // Mean of the uniform levels S + delta .. M.
        assert_eq!(mean_num * 2, n * (start + ceiling + delta));
    }
}

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

#[test]
fn daylight_is_the_pool_level_where_a_book_returns_more_than_it_costs() {
    // f = 1% of the stake on top (BPS 100), the game's return on the stake R = 96%: a unit
    // book pays 1.01 and expects back 0.96 + f P / (M - P). It passes its cost once
    // P / (M - P) >= 5, at P >= 5M/6.
    let (f, r_num, r_den) = (100u128, 96u128, 100u128);
    let m = 6_000u128;
    let at = |p: u128| p * f * r_den >= (BPS + f) * r_den * (m - p) - r_num * BPS * (m - p);
    assert!(!at(4_999));
    assert!(at(5_000));
}

mod pools {
    //! Over random books, draws and ends at two games with pools: every invariant after every
    //! block (the pool's ledger, its ceiling, conservation over every pool and every feed locked
    //! in a book), and players' MINE moved only by stakes, feeds, returns and jackpots.
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]
        #[test]
        fn feeds_wins_and_ends_conserve(
            steps in proptest::collection::vec((0u8..4, 1u128..400, any::<u128>(), 0u8..8), 1..60)
        ) {
            let mut c = house();
            c.ok(vec![
                pool(ROULETTE, PoolTerms { ceiling: 20 * MINE, ..terms() }),
                pool(OTHER, PoolTerms { end: PoolEnd::Roll(ROULETTE), ceiling: 8 * MINE, start: MINE, ..terms() }),
            ]);
            let players = [u(1), u(2), u(3), u(4)];
            let total = |c: &Chain| players.iter().map(|p| c.mine_of(*p)).sum::<u128>();
            let start = total(&c) + c.s.house.cash;
            for (who, stake, x, what) in steps {
                let game = if what % 2 == 0 { ROULETTE } else { OTHER };
                if !mine_kernel::house::is_on(&c.s, game) {
                    c.chain(ChainInput::HouseGame { game, on: true });
                }
                let round = c.s.house.next_round;
                let stake = stake * MINE / 10;
                let terms = c.s.house_pools[&game].terms;
                let feed = jackpot::feed_of(&terms, stake).unwrap();
                let item = c.tx(players[who as usize], bet(round, game, stake, feed));
                if c.block(vec![item]).is_empty() {
                    let p = c.s.house_pools[&game].clone();
                    let (delta, _) = jackpot::parts(&terms, feed);
                    let d = jackpot::draw_range(&p, delta).map_or(0, |n| x % n);
                    let returned = if x % 3 == 0 { 2 * stake } else { 0 };
                    assert_clean(&c.block(vec![settle(round, returned, draw(p.balance, d))]));
                }
                if what >= 6 {
                    c.chain(ChainInput::HouseGame { game, on: false });
                    let p = c.s.house_pools[&game].clone();
                    let w = jackpot::end_weight(&p);
                    if jackpot::may_end(&c.s, game) && (w > 0 || p.terms.end != PoolEnd::Draw) {
                        let pick = if w == 0 { 0 } else { x % w };
                        assert_clean(&c.block(vec![Item::Table(TableInput::HousePoolEnd { game, pick })]));
                    }
                }
            }
            // MINE only moved between the players, the house and the pools.
            let pools: u128 = c.s.house_pools.values().map(|p| p.balance + p.reserve).sum();
            prop_assert_eq!(total(&c) + c.s.house.cash + pools, start);
            for p in c.s.house_pools.values() {
                prop_assert!(p.balance < p.terms.ceiling);
            }
        }
    }
}
