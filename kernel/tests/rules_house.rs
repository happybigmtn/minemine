//! House mode's money (GDD decisions 143 and 144; `docs/build/HOUSE-MODE.md`; `src/house.rs`):
//! the bank, its loan and its share of the treasury's credit, the two-seat round with its cover
//! held, the fee to stakers, the limit, the kinds of MINE, one rule a test.

mod common;

use common::*;
use mine_kernel::state::HouseRound;
use mine_kernel::{
    AccountId, Amount, Effect, GameId, Item, Params, Refusal, Returned, RuleAccount, TableInput,
    TxBody, MINE,
};

const ROULETTE: GameId = GameId(6);

/// Tables open on the settled parameters, accounts 1 to 4 with 250 MINE each, and a bank of
/// 50,000 MINE: its share of what was mined, and the rest moved to it from the treasury (the test
/// chain has no market's reserve to lend).
fn house() -> Chain {
    house_with(settled())
}

fn house_with(params: Params) -> Chain {
    let mut c = Chain::new(params);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=4).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    // The held-back 3% of what opening tables mined is the bank's already.
    let have = c.s.house.free;
    assert!(have > 0 && have < 50_000 * MINE);
    endow(&mut c, 50_000 * MINE - have);
    c
}

/// Moves MINE from the treasury's account to the bank, as a credit would, between blocks.
fn endow(c: &mut Chain, amount: Amount) {
    let treasury = treasury();
    c.s.accounts.get_mut(&treasury).expect("the treasury").mine -= amount;
    c.s.house.free += amount;
    c.s.house.credited += amount;
}

fn bet(round: u64, stake: Amount, cover: Amount) -> TxBody {
    TxBody::HouseBet {
        round,
        game: ROULETTE,
        stake,
        cover,
    }
}

fn settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle { round, returned })
}

fn give_back(round: u64) -> Item {
    Item::Table(TableInput::HouseReturn { round })
}

#[test]
fn the_bank_takes_the_day_one_loan_from_the_markets_reserve_at_genesis() {
    // The forward's chain stores most of the first block's MINE in the market's reserve.
    let p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    let mut without = p.clone();
    without.house.loan = 0;
    let (with, none) = (Chain::new(p.clone()), Chain::new(without));
    assert_eq!(with.s.house.loaned, 1_000_000 * MINE);
    assert_eq!(with.s.house.free, 1_000_000 * MINE);
    assert_eq!(with.s.house.credited, 1_000_000 * MINE);
    assert_eq!(
        none.rule(RuleAccount::MarketReserve) - with.rule(RuleAccount::MarketReserve),
        1_000_000 * MINE
    );
    // A chain whose reserve is empty at genesis lends nothing.
    let ember = Chain::settled();
    assert_eq!(ember.s.house.loaned, 0);
}

#[test]
fn the_held_back_share_repays_the_loan_first_and_then_credits_the_bank() {
    let mut p = Params::settled(mine_kernel::testkit::keys(), GENESIS_MS);
    p.house.loan = 300 * MINE;
    let mut c = Chain::new(p);
    let reserve = c.rule(RuleAccount::MarketReserve);
    // One epoch of 15,000 MINE: the treasury's credit is as much again, and 3% of it is 450.
    c.mine(&[(u(1), ALL_MINUTES)]);
    assert_eq!(c.s.house.repaid, 300 * MINE);
    assert_eq!(c.s.house.free, 300 * MINE + 150 * MINE);
    assert_eq!(c.s.house.credited, 300 * MINE + 150 * MINE);
    // The reserve has its 4% of the credit and the loan back.
    assert_eq!(
        c.rule(RuleAccount::MarketReserve),
        reserve + 600 * MINE + 300 * MINE
    );
    assert_eq!(c.rule(RuleAccount::HeldBack), 0);
    c.mine(&[(u(1), ALL_MINUTES)]);
    assert_eq!(c.s.house.repaid, 300 * MINE);
    assert_eq!(c.s.house.free, 300 * MINE + 600 * MINE);
}

#[test]
fn a_house_bet_holds_the_stake_and_the_bank_puts_up_the_cover() {
    let mut c = house();
    let effects = c.run(u(1), bet(0, 2 * MINE, 2 * MINE));
    assert_eq!(effects, vec![]);
    assert_eq!(c.mine_of(u(1)), 248 * MINE);
    assert_eq!(c.s.house.free, 49_998 * MINE);
    assert_eq!(c.s.house.covers, 2 * MINE);
    assert_eq!(c.s.house.next_round, 1);
    assert_eq!(
        c.s.house_rounds[&0],
        HouseRound {
            account: u(1),
            game: ROULETTE,
            stake: 2 * MINE,
            cover: 2 * MINE,
            opened_ms: c.s.time_ms,
        }
    );
}

#[test]
fn a_winning_round_pays_the_return_less_two_percent_of_the_net_to_stakers() {
    let mut c = house();
    c.run(u(1), bet(0, 3 * MINE, 6 * MINE));
    let staked_revenue = c.s.revenue.mine_today;
    // Returned 9 for a stake of 3: the net is 6 and the fee 0.12.
    let effects = c.ok(vec![settle(0, 9 * MINE)]);
    let fee = 12 * MINE / 100;
    assert_eq!(
        effects,
        vec![Effect::HouseSettled {
            round: 0,
            account: u(1),
            game: ROULETTE,
            stake: 3 * MINE,
            cover: 6 * MINE,
            returned: 9 * MINE,
            fee,
        }]
    );
    assert_eq!(c.mine_of(u(1)), 247 * MINE + 9 * MINE - fee);
    assert_eq!(c.s.revenue.mine_today, staked_revenue + fee);
    assert_eq!(c.s.house.free, 50_000 * MINE - 6 * MINE);
    assert_eq!(c.s.house.covers, 0);
    assert_eq!(c.s.house.lost, 6 * MINE);
    assert_eq!(c.s.house.fees, fee);
    assert!(c.s.house_rounds.is_empty());
}

#[test]
fn the_fee_is_rounded_down_and_a_push_or_a_loss_pays_none() {
    let mut c = house();
    // A net of 49 units: 2% is 0.98 of a unit, so the fee is nothing.
    c.run(u(1), bet(0, MINE, MINE));
    let effects = c.ok(vec![settle(0, MINE + 49)]);
    assert!(matches!(effects[..], [Effect::HouseSettled { fee: 0, .. }]));
    // A net of 50 units pays one.
    c.run(u(1), bet(1, MINE, MINE));
    let effects = c.ok(vec![settle(1, MINE + 50)]);
    assert!(matches!(effects[..], [Effect::HouseSettled { fee: 1, .. }]));
    // A push and a loss.
    c.run(u(1), bet(2, MINE, MINE));
    c.run(u(1), bet(3, MINE, MINE));
    let before = c.mine_of(u(1));
    let effects = c.ok(vec![settle(2, MINE), settle(3, 0)]);
    assert!(effects
        .iter()
        .all(|e| matches!(e, Effect::HouseSettled { fee: 0, .. })));
    assert_eq!(c.mine_of(u(1)), before + MINE);
    assert_eq!(c.s.house.won, MINE);
}

#[test]
fn a_round_returns_at_most_its_stake_and_cover() {
    let mut c = house();
    c.run(u(1), bet(0, MINE, 2 * MINE));
    c.refuse_item(settle(0, 3 * MINE + 1), Refusal::HouseStake);
    c.ok(vec![settle(0, 3 * MINE)]);
}

#[test]
fn a_round_stakes_at_least_the_least() {
    let mut c = house();
    c.refuse_tx(u(1), bet(0, MINE / 100 - 1, 0), Refusal::HouseStake);
    c.run(u(1), bet(0, MINE / 100, 0));
}

#[test]
fn a_rounds_number_is_new_and_a_settlement_names_an_open_round() {
    let mut c = house();
    c.run(u(1), bet(4, MINE, MINE));
    c.refuse_tx(u(2), bet(4, MINE, MINE), Refusal::HouseRound);
    c.refuse_tx(u(2), bet(3, MINE, MINE), Refusal::HouseRound);
    c.refuse_item(settle(5, 0), Refusal::HouseRound);
    c.refuse_item(give_back(5), Refusal::HouseRound);
    c.run(u(2), bet(5, MINE, MINE));
}

#[test]
fn the_bank_covers_a_round_only_inside_the_limit() {
    let mut c = house();
    // c = 0.01% of a free bank of 50,000 is 5: stake x cover at most 25 (MINE squared). An
    // even-money bet of 5 is the largest; 5 and one unit is over.
    c.refuse_tx(
        u(1),
        bet(0, 5 * MINE + 1, 5 * MINE + 1),
        Refusal::HouseLimit,
    );
    // A long shot: a stake of 1 may have a cover of 25, not more.
    c.refuse_tx(u(1), bet(0, MINE, 25 * MINE + 1), Refusal::HouseLimit);
    c.run(u(1), bet(0, MINE, 25 * MINE));
    // A round that risks nothing (a whole hedge) needs no cover and is never over the limit.
    c.run(u(2), bet(1, 200 * MINE, 0));
    assert_eq!(
        mine_kernel::house::largest_stake(50_000 * MINE, 0, 2, 1, 100, 500),
        5 * MINE
    );
}

#[test]
fn open_covers_take_at_most_five_percent_of_the_bank() {
    let mut p = settled();
    // The limit opened wide, so that only the share of the bank binds.
    p.house.limit_ppm = 1_000_000;
    let mut c = house_with(p);
    // 5% of 50,000 is 2,500 in covers at once.
    c.run(u(1), bet(0, MINE, 2_400 * MINE));
    c.refuse_tx(u(2), bet(1, MINE, 101 * MINE), Refusal::HouseLimit);
    c.run(u(2), bet(1, MINE, 100 * MINE));
    // And a cover is never over what is free.
    endow(&mut c, 0);
    assert!(!mine_kernel::house::may_cover(
        10, 0, 1, 11, 1_000_000, 10_000
    ));
}

/// Account 9 holds a grant's bound MINE and 250 checked mined MINE, and no ordinary MINE.
fn with_mined_only(c: &mut Chain) {
    c.ok(vec![c.tx(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    )]);
    c.mine(&[(u(9), minutes(0, 1))]);
    assert!(c.bound_of(u(9)) > 0);
    assert_eq!(c.mined_of(u(9)), (250 * MINE, 0));
    assert_eq!(c.mine_of(u(9)), 0);
}

#[test]
fn only_ordinary_mine_is_staked_never_bound_mined_or_unchecked() {
    let mut c = house();
    with_mined_only(&mut c);
    let (bound, mined) = (c.bound_of(u(9)), c.mined_of(u(9)));
    c.refuse_tx(u(9), bet(0, 2 * MINE, 2 * MINE), Refusal::Insufficient);
    assert_eq!((c.bound_of(u(9)), c.mined_of(u(9))), (bound, mined));
    // Account 1 has passed a check (it was funded), so its next hour's shares land unchecked.
    let next = c.s.epoch + 1;
    c.goto(next / 24, next % 24, vec![]);
    let epoch = c.s.epoch;
    let start = c.time_of(epoch / 24, epoch % 24);
    let minute = mine_kernel::MinuteShares {
        epoch,
        minute: 0,
        accounts: vec![u(1)],
    };
    assert_clean(&c.at(start + MINUTE, None, vec![Item::Minute(minute)]));
    let (_, fresh) = c.mined_of(u(1));
    assert!(fresh > 0, "a minute landed unchecked");
    // Its unchecked MINE does not make up a stake over its ordinary MINE.
    let ordinary = c.mine_of(u(1));
    c.refuse_tx(u(1), bet(0, ordinary + 1, 0), Refusal::Insufficient);
    c.run(u(1), bet(0, 2 * MINE, 2 * MINE));
    assert_eq!(c.mined_of(u(1)).1, fresh);
    assert_eq!(c.s.accounts[&u(1)].in_play, 0);
    // A win comes back as ordinary MINE: it was staked as ordinary MINE.
    c.ok(vec![settle(0, 4 * MINE)]);
    assert_eq!(c.mine_of(u(1)), ordinary + 2 * MINE - 4 * MINE / 100);
    assert_eq!(c.mined_of(u(1)).1, fresh);
}

#[test]
fn two_accounts_betting_opposite_sides_free_no_mined_mine() {
    // The hedge across two accounts of one owner: account 9 would stake mined MINE on one side,
    // account 1 ordinary MINE on the other. If the bank took mined MINE in and paid ordinary MINE
    // out, the pair would turn mined MINE into ordinary MINE at no expected cost (decision 74).
    let mut c = house();
    with_mined_only(&mut c);
    let mined = c.mined_of(u(9)).0;
    let items = c.txs(&[
        (u(9), bet(0, 5 * MINE, 5 * MINE)),
        (u(1), bet(1, 5 * MINE, 5 * MINE)),
    ]);
    let effects = c.block(items);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::Insufficient
        }]
    );
    // Whatever account 1's round does, account 9's mined MINE is where it was, and nothing it
    // held reached the bank.
    c.ok(vec![settle(1, 10 * MINE)]);
    assert_eq!(c.mined_of(u(9)).0, mined);
    assert_eq!(c.mine_of(u(9)), 0);
}

#[test]
fn a_returned_round_gives_the_stake_back_whole_and_the_cover_to_the_bank() {
    let mut c = house();
    c.run(u(1), bet(0, 2 * MINE, 30 * MINE / 10));
    let effects = c.ok(vec![give_back(0)]);
    assert_eq!(
        effects,
        vec![Effect::HouseReturned {
            round: 0,
            account: u(1),
            stake: 2 * MINE,
            why: Returned::House,
        }]
    );
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
    assert_eq!(c.s.house.free, 50_000 * MINE);
    assert_eq!(c.s.house.covers, 0);
}

#[test]
fn a_round_open_past_its_limit_is_returned_whole() {
    let mut c = house();
    c.run(u(1), bet(0, MINE, MINE));
    let limit = c.s.params.house.round_max_ms;
    assert_eq!(c.after(limit, vec![]), vec![]);
    let effects = c.after(1, vec![]);
    assert!(effects.contains(&Effect::HouseReturned {
        round: 0,
        account: u(1),
        stake: MINE,
        why: Returned::TooOld,
    }));
    assert_eq!(c.mine_of(u(1)), 250 * MINE);
}

#[test]
fn the_projects_keys_and_a_delegated_key_play_no_house_round() {
    let mut c = house();
    c.refuse_tx(treasury(), bet(0, MINE, MINE), Refusal::NotAllowed);
    c.run(
        u(1),
        TxBody::Delegate {
            key: u(7),
            budget: 10 * MINE,
            expires_epoch: 1_000,
            agent_bps: 0,
        },
    );
    c.refuse_tx(u(7), bet(0, MINE, MINE), Refusal::NotAllowed);
}

#[test]
fn a_house_bet_waits_for_tables_to_open_and_for_a_suspended_game() {
    let mut c = Chain::settled();
    c.fund(&[(u(1), 1)]);
    c.refuse_tx(u(1), bet(0, MINE, 0), Refusal::TablesShut);
    let mut c = house();
    c.s.suspended.insert(ROULETTE);
    c.refuse_tx(u(1), bet(0, MINE, 0), Refusal::GameSuspended);
}

#[test]
fn the_bank_never_holds_mine_except_by_rounds_and_credits() {
    // Many rounds, won and lost, with the invariants checked after every block (`Chain::apply`).
    let mut c = house();
    for (round, i) in (0..40u128).enumerate() {
        let round = round as u64;
        let who = u(1 + (i % 4) as u8);
        let stake = MINE / 10 + i * 1_000;
        let cover = stake * (1 + i % 5);
        c.run(who, bet(round, stake, cover));
        let returned = match i % 3 {
            0 => 0,
            1 => stake,
            _ => stake + cover,
        };
        c.ok(vec![settle(round, returned)]);
    }
    let bank = c.s.house;
    assert_eq!(
        bank.free + bank.covers + bank.lost,
        bank.credited + bank.won
    );
    assert_eq!(bank.covers, 0);
}

mod laundering {
    //! No sequence of house rounds, across any accounts, gives players more ordinary MINE than
    //! they staked as ordinary MINE and the bank paid them from its own; and no round moves any
    //! account's bound, mined or unchecked MINE.
    use super::*;
    use proptest::prelude::*;

    fn kinds(c: &Chain, who: AccountId) -> (Amount, Amount, Amount) {
        let (mined, fresh) = c.mined_of(who);
        (c.bound_of(who), mined, fresh)
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]
        #[test]
        fn no_round_frees_any_kind_of_mine(
            steps in proptest::collection::vec((0u8..5, 1u128..400, 0u128..5, 0u8..4, any::<bool>()), 1..40)
        ) {
            let mut c = house();
            with_mined_only(&mut c);
            let players = [u(1), u(2), u(3), u(4), u(9)];
            let start: Vec<_> = players.iter().map(|p| kinds(&c, *p)).collect();
            let ordinary = |c: &Chain| players.iter().map(|p| c.mine_of(*p)).sum::<Amount>();
            let before = ordinary(&c);
            let mut open: Vec<(u64, Amount, Amount)> = Vec::new();
            for (who, stake, times, outcome, settle_now) in steps {
                let (stake, round) = (stake * MINE / 100, c.s.house.next_round);
                let cover = stake * times;
                let item = c.tx(players[who as usize], bet(round, stake, cover));
                if c.block(vec![item]).is_empty() {
                    open.push((round, stake, cover));
                }
                if settle_now {
                    if let Some((round, stake, cover)) = open.pop() {
                        let returned = match outcome {
                            0 => 0,
                            1 => stake,
                            2 => stake + cover / 2,
                            _ => stake + cover,
                        };
                        assert_clean(&c.block(vec![settle(round, returned)]));
                    }
                }
            }
            for (i, p) in players.iter().enumerate() {
                prop_assert_eq!(kinds(&c, *p), start[i]);
            }
            // Players' ordinary MINE moved by exactly what the bank paid them from its own
            // (what it lost, less the fees), less what it won, less the stakes still open.
            let bank = c.s.house;
            let open_stakes: Amount = c.s.house_rounds.values().map(|r| r.stake).sum();
            prop_assert_eq!(
                ordinary(&c) + bank.won + open_stakes + bank.fees,
                before + bank.lost
            );
        }
    }
}
