//! Review of the daily close and EDGE sharing (`house.rs`, `settled`, `claim`) and the Hearth
//! (`hearth.rs`): the reward index's accrual is computed as `units x delta / 10^18` in 256 bits,
//! and a quotient that does not fit in 128 bits comes back as `u128::MAX` (`accrue`). An account
//! holding that accrual then panics the kernel on claim (`claimed` past `committed`), and any
//! later nonzero accrual panics inside `settled` itself — a halt, or a read that takes the
//! gateway down with it.

mod common;

use common::*;
use mine_kernel::house;
use mine_kernel::{Amount, Effect, GameId, Item, TableInput, TxBody, MINE};

const ROULETTE: GameId = GameId(100);

fn bet(round: u64, stake: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost,
        cost_frac: 0,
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

/// Two losing days, so the close that activates the first day's EDGE also has earnings to
/// share: u1's pending EDGE joins the eligible supply and the index takes its first step. The
/// house holds its whole 100M MINE allocation, so it stands in tier 3 and the day's earnings
/// all go to holders.
fn edge_position() -> Chain {
    let mut p = settled();
    p.house.allocation = 100_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 1), (u(2), 1)]);
    c.run(u(1), bet(0, 19 * MINE, MINE));
    c.ok(vec![settle(0, 0)]);
    c.run(u(2), bet(1, 38 * MINE, 2 * MINE));
    c.ok(vec![settle(1, 0)]);
    c.goto(c.s.day + 1, 0, vec![]);
    c.run(u(1), bet(2, 19 * MINE, MINE));
    c.ok(vec![settle(2, 0)]);
    c.goto(c.s.day + 1, 0, vec![]);
    c
}

#[test]
fn the_index_pays_holders_after_a_close() {
    let c = edge_position();
    assert!(c.s.house.supply >= house::MIN_SHARING);
    assert!(c.s.house.committed > 0);
    let a = house::edge_of(&c.s, &u(1));
    assert!(a.eligible > 0 && a.checkpoint <= c.s.house.index);
}

/// `units x delta / 10^18` past 128 bits: `accrue` answers `u128::MAX`. What the account may
/// ever be paid is what the index committed, less what was claimed — never more, and never a
/// panic. Today the same state panics inside `claim` (`claimed` past `committed`) or inside
/// `settled` itself (`add` on a stored accrual).
#[test]
fn an_accrual_past_what_the_index_committed_pays_only_what_is_committed() {
    let mut c = edge_position();
    let committed = c.s.house.committed;
    let claimed = c.s.house.claimed;
    // An index no honest close produces, and an eligible balance to match: the product
    // `eligible x delta` overflows the 256-bit quotient's 128-bit answer.
    c.s.house.index = u128::MAX;
    {
        let a = c.s.house_edge.get_mut(&u(1)).expect("u1 has EDGE");
        a.eligible = 1 << 80;
        a.accrued = 7;
        a.checkpoint = 0;
    }
    let before = c.mine_of(u(1));
    let effects = c.run(u(1), TxBody::HouseClaim);
    let paid = the(&effects, |e| match e {
        Effect::HouseClaimed { account, amount } if *account == u(1) => Some(*amount),
        _ => None,
    });
    // Never more than the index committed and nobody has claimed.
    assert!(
        paid <= committed - claimed,
        "paid {paid} past committed {committed}"
    );
    assert_eq!(c.mine_of(u(1)) - before, paid);
    assert!(c.s.house.claimed <= c.s.house.committed);
    // The account's record is consistent afterwards: no phantom accrual left to panic on.
    let _ = house::edge_of(&c.s, &u(1));
}
