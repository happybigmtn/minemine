//! The money path review of 2026-11-15 (`docs/build/CASINO-GRILL.md`, "the house's money path"):
//! the reviewer's kernel reproductions (`review-a`, `chain/kernel/tests/review_a.rs`), turned into
//! regression tests of the fixes. Each asserted the bad behaviour; each now asserts the rule.

mod common;

use common::*;
use mine_kernel::{
    hearth, house, AccountId, Amount, Effect, GameId, Item, Params, Refusal, TableInput, TxBody,
    MINE,
};

const ROULETTE: GameId = GameId(100);
const CRAPS: GameId = GameId(102);
const REACH: GameId = GameId(106);

fn house_for(players: u8) -> Chain {
    let mut p: Params = settled();
    p.house.allocation = 10_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    let list: Vec<(AccountId, u32)> = (1..=players).map(|n| (u(n), 1)).collect();
    c.fund(&list);
    c
}

/// Reach's top island (x1,000) as the house layer quotes it: C = 2/100 of the stake.
fn island_1000(round: u64, stake: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: REACH,
        stake,
        most_stake: stake,
        max_profit: 999 * stake,
        cost: stake / 50,
        cost_frac: 0,
        long: true,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

/// Finding 3. A take from the Hearth used to hand back a long shot's whole C on a loss while the
/// whole C stood as EDGE: the player bore about 0.1% of C and kept all its EDGE, paid for by the
/// Hearth's givers. Now the take cancels as much of the day's pending EDGE, so what the Hearth
/// hands back is never also kept as EDGE.
#[test]
fn a_take_from_the_hearth_cancels_the_days_edge_it_hands_back() {
    let stake = 40 * MINE;
    let c_whole = stake / 50; // 0.8 MINE
    let mut c = house_for(2);
    let given = 100 * MINE;
    let g = c.tx(u(2), TxBody::HearthGive { amount: given });
    c.ok(vec![g]);
    let start = c.mine_of(u(1));
    c.run(u(1), island_1000(0, stake));
    c.ok(vec![Item::Table(TableInput::HouseSettle {
        round: 0,
        returned: 0,
        jackpot: None,
    })]);
    assert_eq!(hearth::due(&hearth::today(&c.s, &u(1))), c_whole);
    let issued = c.s.house.issued;
    assert_eq!(c.s.house_edge[&u(1)].pending, vec![(c.s.day, c_whole)]);
    let fx = c.run(u(1), TxBody::HearthTake);
    assert!(fx.contains(&Effect::HearthTaken {
        account: u(1),
        amount: c_whole,
        edge: c_whole,
    }));
    let lost = start - c.mine_of(u(1));
    assert_eq!(lost, stake - c_whole, "the Hearth gave back the whole C");
    // And the EDGE that C earned is gone: from the account, the day's pending and the house's
    // issued count together (`check_house` holds them equal after every block).
    assert!(c.s.house_edge[&u(1)].pending.is_empty());
    assert_eq!(c.s.house.issued, issued - c_whole);
    assert!(!c.s.house_pending.contains_key(&c.s.day));
    // A second take that day finds nothing more.
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
}

/// Finding 3, the part of the day's EDGE a take does not reach: EDGE earned on an earlier day (or
/// by another account) is never cancelled, and a take cancels at most what is still pending today.
#[test]
fn a_take_cancels_only_the_takers_edge_of_the_day() {
    let stake = 40 * MINE;
    let mut c = house_for(3);
    let g = c.tx(u(2), TxBody::HearthGive { amount: 100 * MINE });
    c.ok(vec![g]);
    // Account 3 loses the same long shot and takes nothing: its EDGE stands.
    c.run(u(3), island_1000(0, stake));
    c.run(u(1), island_1000(1, stake));
    for round in 0..2 {
        c.ok(vec![Item::Table(TableInput::HouseSettle {
            round,
            returned: 0,
            jackpot: None,
        })]);
    }
    let three = c.s.house_edge[&u(3)].clone();
    c.run(u(1), TxBody::HearthTake);
    assert_eq!(
        c.s.house_edge[&u(3)],
        three,
        "another account's EDGE is untouched"
    );
    assert_eq!(
        c.s.house.issued,
        stake / 50,
        "only the taker's day was cancelled"
    );
}

/// Finding 2. A2 counted a book's maximum profit at acceptance and never gave it back, so books
/// that come straight back whole (a Ridge Come alone, quoted at C = 0 and three times its stake)
/// shut the whole casino to every player until the hour turned. Now a book alone that comes back
/// at exactly its stake with C = 0 gives its count back to both hour counts.
#[test]
fn books_that_come_back_whole_give_the_hours_limit_back() {
    let mut p: Params = settled();
    // K = K_min = 1,000 MINE, so A1 is 20 MINE and A2 across the casino 100 MINE.
    p.house.allocation = 1_000 * MINE;
    p.house.k_min = 1_000 * MINE;
    p.house.floor = 0;
    p.house.tier2_from = 0;
    p.house.tier3_from = 0;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    let come = |round: u64| TxBody::HouseBet {
        hand: None,
        round,
        game: CRAPS,
        stake: 6 * MINE,
        most_stake: 12 * MINE,
        max_profit: 18 * MINE,
        cost: 0,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    let start = c.mine_of(u(1));
    for round in 0..5 {
        c.run(u(1), come(round));
    }
    assert_eq!(c.s.house.hour_profit, 90 * MINE);
    for round in 0..5 {
        c.ok(vec![Item::Table(TableInput::HouseStep {
            round,
            cost: 0,
            cost_frac: 0,
        })]);
        c.ok(vec![Item::Table(TableInput::HouseSettle {
            round,
            returned: 6 * MINE,
            jackpot: None,
        })]);
    }
    assert_eq!(c.mine_of(u(1)), start, "the five books cost nothing");
    assert_eq!(
        c.s.house.hour_profit, 0,
        "and hold nothing of the hour's limit"
    );
    assert!(!c.s.house_tables.contains_key(&CRAPS));
    // Another player, another game, a book of 11 MINE of maximum profit: admitted.
    let red = TxBody::HouseBet {
        hand: None,
        round: 5,
        game: ROULETTE,
        stake: 11 * MINE,
        most_stake: 11 * MINE,
        max_profit: 11 * MINE,
        cost: 0,
        cost_frac: 578_947_368_421_052_631,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    assert_eq!(
        house::admission(&c.s, ROULETTE, 11 * MINE, 11 * MINE, false),
        None
    );
    let fx = c.run(u(2), red);
    assert_clean(&fx);
    assert_eq!(c.s.house.hour_profit, 11 * MINE);
}

/// Finding 2, as written for a settled book: a book that settles any other way (a long shot lost,
/// a book that came back at its stake having been charged C) keeps counting in the hour, since
/// A2 is a limit on the maximum profit accepted in the hour, won or lost. And a book returned
/// whole (`HouseReturn`, the sweep, a gap) gives its count back, as does a whole shared round.
#[test]
fn a_settled_book_keeps_its_count_and_a_returned_one_gives_it_back() {
    let mut c = house_for(2);
    // A long shot lost: its 999 x stake still counts in the hour.
    c.run(u(1), island_1000(0, MINE));
    c.ok(vec![Item::Table(TableInput::HouseSettle {
        round: 0,
        returned: 0,
        jackpot: None,
    })]);
    assert_eq!(c.s.house.hour_profit, 999 * MINE);
    // A book charged C that comes back at exactly its stake (a push) keeps counting too.
    let push = TxBody::HouseBet {
        hand: None,
        round: 1,
        game: ROULETTE,
        stake: MINE,
        most_stake: MINE,
        max_profit: MINE,
        cost: 0,
        cost_frac: 52_631_578_947_368_421,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    c.run(u(1), push);
    c.ok(vec![Item::Table(TableInput::HouseSettle {
        round: 1,
        returned: MINE,
        jackpot: None,
    })]);
    assert_eq!(c.s.house.hour_profit, 1_000 * MINE);
    // A book returned whole by the house layer before its chance was used gives it back.
    c.run(u(2), island_1000(2, MINE));
    assert_eq!(c.s.house.hour_profit, 1_999 * MINE);
    c.ok(vec![Item::Table(TableInput::HouseReturn { round: 2 })]);
    assert_eq!(c.s.house.hour_profit, 1_000 * MINE);
    let table = c.s.house_tables[&REACH];
    assert_eq!((table.open, table.hour_profit), (0, 999 * MINE));
}

/// Finding 2 across the hour: a book accepted in an hour that is over gives nothing back to the
/// hour now (its count was in the hour that ended).
#[test]
fn a_book_of_an_earlier_hour_gives_nothing_back_to_this_one() {
    let mut c = house_for(2);
    c.run(u(1), island_1000(0, MINE));
    c.after(3_600_000, vec![]);
    c.run(u(2), island_1000(1, MINE));
    assert_eq!(c.s.house.hour_profit, 999 * MINE);
    // Returned by the house layer, or by the sweep once it is past its limit: either way.
    c.block(vec![Item::Table(TableInput::HouseReturn { round: 0 })]);
    assert!(!c.s.house_rounds.contains_key(&0));
    assert_eq!(
        c.s.house.hour_profit,
        999 * MINE,
        "the new hour keeps its own count"
    );
}
