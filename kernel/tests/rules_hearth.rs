//! The social layer's money (`docs/build/HOUSE-API.md`, "The social layer"; `src/hearth.rs`): an
//! account's casino day (its net result against the house and the expected cost it paid since
//! the last close), and the Hearth, which takes gifts of ordinary MINE and lets an account that
//! is down on the day take at most `min(C today, loss today - C today) - taken today`. The farming case:
//! many accounts in hedged pairs, each taking all it may, lose in expectation (exactly, by
//! enumeration of every pocket through the kernel) and in a long seeded run.

mod common;

use common::*;
use mine_kernel::hearth::{self, due};
use mine_kernel::{
    AccountId, Amount, DayTally, Effect, GameId, Item, Params, Refusal, TableInput, TxBody, MINE,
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

/// A book of `stake` on an even chance of the American wheel: C is 1/19 of the stake, held as
/// whole units and the remainder, as the house layer quotes it.
fn even(round: u64, stake: Amount) -> TxBody {
    let (cost, frac) = c_of(stake);
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost,
        cost_frac: frac,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

/// `stake / 19` as whole units and the rest in 10^-18.
fn c_of(stake: Amount) -> (Amount, u128) {
    let whole = stake / 19;
    let rest = stake % 19;
    (whole, rest * mine_kernel::house::SCALE / 19)
}

fn settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

fn give(c: &Chain, who: AccountId, amount: Amount) -> Item {
    c.tx(who, TxBody::HearthGive { amount })
}

#[test]
fn a_settled_book_counts_in_its_accounts_day_and_the_close_clears_it() {
    let mut c = house_for(2);
    c.run(u(1), even(0, 19 * MINE));
    c.ok(vec![settle(0, 0)]);
    c.run(u(1), even(1, 38 * MINE));
    c.ok(vec![settle(1, 76 * MINE)]);
    let t = hearth::today(&c.s, &u(1));
    assert_eq!(
        (t.staked, t.returned, t.cost, t.cost_frac),
        (57 * MINE, 76 * MINE, 3 * MINE, 0)
    );
    // Net +19 against the house, 3 EDGE earned today; nothing for an account that has not played.
    assert_eq!(
        hearth::today(&c.s, &u(2)),
        DayTally {
            day: c.s.day,
            ..DayTally::default()
        }
    );
    // At the next day's first block the day is new: the tally counts as zero, with nothing written.
    let day = c.s.day + 1;
    c.goto(day, 0, vec![]);
    let t = hearth::today(&c.s, &u(1));
    assert_eq!((t.staked, t.returned, t.cost), (0, 0, 0));
    assert_eq!(c.s.house_days[&u(1)].staked, 57 * MINE);
}

#[test]
fn the_hearth_takes_ordinary_mine_only_and_holds_what_it_is_given() {
    let mut c = house_for(2);
    c.refuse_tx(u(1), TxBody::HearthGive { amount: 0 }, Refusal::ZeroAmount);
    // Bound MINE cannot be given: only ordinary MINE is.
    c.ok(vec![c.tx(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    )]);
    {
        let acct = c.s.accounts.get_mut(&u(9)).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert!(c.bound_of(u(9)) > 0 && c.mine_of(u(9)) == 0);
    c.refuse_tx(
        u(9),
        TxBody::HearthGive { amount: MINE },
        Refusal::Insufficient,
    );
    // The project's keys give nothing here.
    c.refuse_tx(
        treasury(),
        TxBody::HearthGive { amount: MINE },
        Refusal::NotAllowed,
    );
    let before = c.mine_of(u(1));
    let fx = c.ok(vec![give(&c, u(1), 5 * MINE)]);
    assert_eq!(c.mine_of(u(1)), before - 5 * MINE);
    assert_eq!(
        (c.s.hearth.balance, c.s.hearth.given, c.s.hearth.gifts),
        (5 * MINE, 5 * MINE, 1)
    );
    assert!(fx.contains(&Effect::HearthGiven {
        account: u(1),
        amount: 5 * MINE
    }));
}

#[test]
fn an_account_down_on_the_day_takes_at_most_the_expected_cost_it_paid() {
    let mut c = house_for(3);
    c.ok(vec![give(&c, u(3), 100 * MINE)]);
    // Not down: nothing to take.
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
    c.run(u(1), even(0, 38 * MINE));
    c.ok(vec![settle(0, 76 * MINE)]);
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
    // Down 38 on books whose C is 4: it may take 4, the C, not the loss.
    c.run(u(1), even(1, 38 * MINE));
    c.ok(vec![settle(1, 0)]);
    c.run(u(1), even(2, 38 * MINE));
    c.ok(vec![settle(2, 0)]);
    let t = hearth::today(&c.s, &u(1));
    assert_eq!((t.staked - t.returned, t.cost), (38 * MINE, 6 * MINE));
    assert_eq!(due(&t), 6 * MINE);
    let before = c.mine_of(u(1));
    let edge = c.s.house_edge[&u(1)].pending[0].1;
    let fx = c.run(u(1), TxBody::HearthTake);
    // It cancels as much of the day's EDGE (the money path review, finding 3).
    assert!(fx.contains(&Effect::HearthTaken {
        account: u(1),
        amount: 6 * MINE,
        edge: edge.min(6 * MINE),
    }));
    assert_eq!(c.mine_of(u(1)), before + 6 * MINE);
    // Taken once, nothing more that day.
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
    // Down by its C or less: what the books were expected to cost, so nothing. Account 2 stakes
    // 19, C 1, and wins back 18: down exactly 1.
    c.run(u(2), even(3, 19 * MINE));
    c.ok(vec![settle(3, 18 * MINE)]);
    assert_eq!(due(&hearth::today(&c.s, &u(2))), 0);
    c.refuse_tx(u(2), TxBody::HearthTake, Refusal::ZeroAmount);
    // At most its loss beyond C. Another 19 (C 1) wins back 18.5: down 1.5 on C 2, nothing
    // beyond it. A third 19 (C 1) wins back 17: down 3.5 on C 3, so 0.5.
    c.run(u(2), even(4, 19 * MINE));
    c.ok(vec![settle(4, 37 * MINE / 2)]);
    assert_eq!(due(&hearth::today(&c.s, &u(2))), 0);
    c.run(u(2), even(5, 19 * MINE));
    c.ok(vec![settle(5, 17 * MINE)]);
    let t = hearth::today(&c.s, &u(2));
    assert_eq!((t.staked - t.returned, t.cost), (MINE * 7 / 2, 3 * MINE));
    assert_eq!(due(&t), MINE / 2);
    // At most what the Hearth holds: it holds 94, and is drained by account 2's take of 0.5.
    c.run(u(2), TxBody::HearthTake);
    assert_eq!(c.s.hearth.balance, 100 * MINE - 6 * MINE - MINE / 2);
    // The next day account 1 is not down: yesterday's loss does not follow it.
    let day = c.s.day + 1;
    c.goto(day, 0, vec![]);
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
}

#[test]
fn a_take_is_at_most_what_the_hearth_holds() {
    let mut c = house_for(2);
    c.ok(vec![give(&c, u(2), MINE)]);
    c.run(u(1), even(0, 190 * MINE));
    c.ok(vec![settle(0, 0)]);
    c.run(u(1), TxBody::HearthTake);
    assert_eq!(c.s.hearth.balance, 0);
    assert_eq!(hearth::today(&c.s, &u(1)).taken, MINE);
    // The rest of its due waits for gifts the same day.
    c.ok(vec![give(&c, u(2), 20 * MINE)]);
    c.run(u(1), TxBody::HearthTake);
    assert_eq!(hearth::today(&c.s, &u(1)).taken, 10 * MINE);
}

#[test]
fn a_day_that_covers_every_outcome_loses_exactly_its_c_and_takes_nothing() {
    // The review's case: 1 MINE on each of the 38 pockets returns 36 of the 38 on every pocket,
    // so the loss is always exactly C (2 MINE). Neither as one book nor as 38 books of one pocket
    // each may it take anything back: the loss is what the books were expected to cost.
    let mut c = house_for(3);
    c.ok(vec![give(&c, u(3), 100 * MINE)]);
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
    // One book of the whole wheel.
    let r = c.s.house.next_round;
    c.run(u(1), straight(r, 38 * MINE, 38));
    c.ok(vec![settle(r, 36 * MINE)]);
    let t = hearth::today(&c.s, &u(1));
    assert_eq!(
        (t.staked - t.returned, t.cost, t.cost_frac),
        (2 * MINE, 2 * MINE, 0)
    );
    assert_eq!(due(&t), 0);
    c.refuse_tx(u(1), TxBody::HearthTake, Refusal::ZeroAmount);
    // 38 books of one pocket each: 37 lose, one returns 36.
    for k in 0..38u64 {
        let r = c.s.house.next_round;
        let mut b = straight(r, MINE, 1);
        if let TxBody::HouseBet { max_profit, .. } = &mut b {
            *max_profit = 35 * MINE;
        }
        c.run(u(2), b);
        c.ok(vec![settle(r, if k == 0 { 36 * MINE } else { 0 })]);
    }
    let t = hearth::today(&c.s, &u(2));
    assert_eq!(t.staked - t.returned, 2 * MINE);
    assert!(t.cost == 2 * MINE || (t.cost == 2 * MINE - 1 && t.cost_frac > 0));
    assert_eq!(due(&t), 0);
    c.refuse_tx(u(2), TxBody::HearthTake, Refusal::ZeroAmount);
    assert_eq!(c.s.hearth.balance, 100 * MINE);
}

/// The pockets of the American wheel that are red.
const RED: [u8; 18] = [
    1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
];

/// What an even bet on red (`red`) or black returns on pocket `p` (37 is 00).
fn returned_on(p: u8, red: bool, stake: Amount) -> Amount {
    let is_red = RED.contains(&p);
    let is_black = (1..=36).contains(&p) && !is_red;
    if (red && is_red) || (!red && is_black) {
        2 * stake
    } else {
        0
    }
}

/// One hedged pair's round through the kernel on pocket `p`, then each takes all it may: the
/// pair's MINE after, against before.
fn pair_round(c: &Chain, p: u8, stake: Amount) -> i128 {
    let mut c = c.clone();
    let (a, b) = (u(1), u(2));
    let before = (c.mine_of(a) + c.mine_of(b)) as i128;
    let r = c.s.house.next_round;
    c.ok(c.txs(&[(a, even(r, stake)), (b, even(r + 1, stake))]));
    c.ok(vec![
        settle(r, returned_on(p, true, stake)),
        settle(r + 1, returned_on(p, false, stake)),
    ]);
    for who in [a, b] {
        let item = c.tx(who, TxBody::HearthTake);
        c.block(vec![item]);
    }
    (c.mine_of(a) + c.mine_of(b)) as i128 - before
}

#[test]
fn farming_the_hearth_with_a_hedged_pair_loses_in_expectation_exactly() {
    let mut c = house_for(3);
    c.ok(vec![give(&c, u(3), 200 * MINE)]);
    let stake = 19 * MINE;
    // Every pocket, through the kernel: the pair pays two Cs (2 MINE) and takes back one C only
    // when one of them loses, both when both do.
    let total: i128 = (0..38u8).map(|p| pair_round(&c, p, stake)).sum();
    // 36 pockets: one wins 19, one loses 19 and takes 1: +1. Two pockets (0, 00): both lose 19
    // and take 1 each: -36. So 36 - 72 = -36 over 38 pockets: -18/19 MINE a round.
    assert_eq!(total, 36 * MINE as i128 - 72 * MINE as i128);
    assert!(total < 0);
}

#[test]
fn farming_the_hearth_with_many_fake_accounts_loses() {
    // Forty accounts in twenty hedged pairs, every pair red against black on every spin, each
    // taking all it may at the end of every day, for five days of eighty spins: the group ends
    // below where it began, every take within its account's C, whatever the draws.
    let accounts = 40u8;
    let mut c = house_for(accounts + 1);
    let giver = u(accounts + 1);
    c.ok(vec![give(&c, giver, 240 * MINE)]);
    let group = |c: &Chain| (1..=accounts).map(|n| c.mine_of(u(n))).sum::<u128>();
    let start = group(&c);
    let stake = MINE;
    let mut seed: u64 = 0x5eed;
    let mut spin = || {
        // The tests' own generator, uniform enough for a fixed run; the chain's draws are not it.
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 38) as u8
    };
    let mut taken_total: Amount = 0;
    for day in 1..=5u64 {
        for _ in 0..80 {
            let p = spin();
            let r = c.s.house.next_round;
            let list: Vec<(AccountId, TxBody)> = (0..accounts)
                .map(|i| (u(i + 1), even(r + u64::from(i), stake)))
                .collect();
            let items = c.txs(&list);
            c.ok(items);
            let settles = (0..accounts)
                .map(|i| settle(r + u64::from(i), returned_on(p, i % 2 == 0, stake)))
                .collect();
            c.ok(settles);
        }
        for n in 1..=accounts {
            let t = hearth::today(&c.s, &u(n));
            let may = due(&t).min(c.s.hearth.balance);
            if may > 0 {
                c.run(u(n), TxBody::HearthTake);
                taken_total += may;
                let t = hearth::today(&c.s, &u(n));
                assert!(t.taken <= t.cost && t.taken + t.cost <= t.staked - t.returned);
            }
        }
        c.goto(day, 0, vec![]);
    }
    let end = group(&c);
    assert!(taken_total > 0, "the run took something from the Hearth");
    assert!(end < start, "the group farmed the Hearth: {start} -> {end}");
}

mod days {
    //! Over random books, gifts, takes and closes: every invariant after every block (the Hearth
    //! holds what was given less what was taken; no day took more than its C), and each take at
    //! most the account's due before it.
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]
        #[test]
        fn gifts_and_takes_conserve_and_never_pass_the_cost(
            steps in proptest::collection::vec((0u8..4, 1u128..200, 0u8..3, 0u8..6), 1..60)
        ) {
            let mut c = house_for(4);
            for (who, stake, outcome, what) in steps {
                let who = u(who + 1);
                let stake = stake * MINE / 10;
                match what {
                    0 => {
                        let item = give(&c, who, stake);
                        c.block(vec![item]);
                    }
                    1 => {
                        let due_before = due(&hearth::today(&c.s, &who)).min(c.s.hearth.balance);
                        let item = c.tx(who, TxBody::HearthTake);
                        let fx = c.block(vec![item]);
                        let took = fx.iter().find_map(|e| match e {
                            Effect::HearthTaken { amount, .. } => Some(*amount),
                            _ => None,
                        });
                        prop_assert_eq!(took.unwrap_or(0), due_before);
                    }
                    2 => {
                        let day = c.s.day + 1;
                        c.goto(day, 0, vec![]);
                    }
                    _ => {
                        let round = c.s.house.next_round;
                        let item = c.tx(who, even(round, stake));
                        if c.block(vec![item]).is_empty() {
                            let returned = [0, stake, 2 * stake][outcome as usize];
                            assert_clean(&c.block(vec![settle(round, returned)]));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_take_in_the_block_that_settled_the_loss_is_within_its_due() {
    // A book settles at a loss and the account takes from the Hearth in the same block, after
    // it: the take's due is the tally as the settle left it, not as the block found it. Release
    // validators run `check_block` on every block (`node/src/exec.rs`), so a check that read the
    // tally from before the block would stop the chain on this ordinary pair of acts.
    let mut c = house_for(3);
    c.ok(vec![give(&c, u(3), 100 * MINE)]);
    c.run(u(1), even(0, 38 * MINE));
    c.ok(vec![settle(0, 0)]);
    c.run(u(1), even(1, 38 * MINE));
    let fx = c.ok(vec![settle(1, 0), c.tx(u(1), TxBody::HearthTake)]);
    assert!(fx.iter().any(|e| matches!(e, Effect::HearthTaken { account, amount, .. } if *account == u(1) && *amount == 4 * MINE)));
    // And a second take in the same block is refused by the rule, not let through by the check.
    c.run(u(1), even(2, 38 * MINE));
    let fx = c.block(vec![
        settle(2, 0),
        c.tx(u(1), TxBody::HearthTake),
        c.tx(u(1), TxBody::HearthTake),
    ]);
    let taken: Amount = fx
        .iter()
        .filter_map(|e| match e {
            Effect::HearthTaken { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(taken, 2 * MINE);
}
