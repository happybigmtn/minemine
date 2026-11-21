//! Bankruptcy-remote guarantees for BOTH houses (EDGE casino house and NDF/TRADE house;
//! `docs/build/BANKRUPTCY-REMOTE.md`, D-304, D-305):
//!
//! 1. **Segregated backing (no contagion):** no sequence of bets, trades, or settlements can move
//!    any other pool (treasury, team, investors, faucet, bots, market reserve, spot liquidity, the
//!    other house, or any bystander account) by even 1 wei.
//! 2. **Player's own money first:** stake or margin always returns immediately and in full on any
//!    win; only profit is subject to house backing.
//! 3. **FIFO claims queue before distributions:** unpaid profit enters a public FIFO queue drained
//!    oldest-first by every unit of future house income before any holder distribution or sweep.
//! 4. **Exposure caps:** per-bet / per-position / open-interest / per-trade limits scale to backing.
//! 5. **Wind-down & retirement:** irreversible `Active -> WindingDown -> Retired`; open claims
//!    survive retirement untouched and drain strictly FIFO on late funding.
//! 6. **Scenario sims:** sustained player win streak -> insolvency queue -> recovery & resumption.

mod common;

use common::{treasury, u, DAY, GENESIS_MS};
use mine_kernel::invariants::{check_block, check_state, total_mine};
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, AccountId, Amount, BlockInputs, ChainInput, Effect, GameId, Item, Params, Refusal,
    RuleAccount, Side, State, TableInput, Tx, TxBody, VaultStatus, MINE,
};
use proptest::prelude::*;

const ROULETTE: GameId = GameId(100);

fn settled_params() -> Params {
    Params::settled(keys(), GENESIS_MS)
}

fn fund_account(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn house_bet(round: u64, game: GameId, stake: Amount, max_profit: Amount, cost: Amount) -> TxBody {
    TxBody::HouseBet {
        round,
        game,
        stake,
        most_stake: stake,
        max_profit,
        cost,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
        hand: None,
    }
}

fn house_settle(round: u64, returned: Amount) -> Item {
    Item::Table(TableInput::HouseSettle {
        round,
        returned,
        jackpot: None,
    })
}

fn fwd_open_ob(id: u64, side: Side, margin: Amount, max_profit: Amount) -> TxBody {
    TxBody::FwdHouseOpen {
        id,
        side,
        margin,
        max_profit,
    }
}

fn fwd_settle_ob(id: u64, returned: Amount) -> Item {
    Item::Table(TableInput::FwdHouseSettle { id, returned })
}

fn step_checked(s: &mut State, dt_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms: s.time_ms + dt_ms,
        beacon: None,
        seed: [0; 32],
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("block invariants hold");
    *s = next;
    fx
}

fn step_with(s: &mut State, dt_ms: u64, build: impl FnOnce(&State) -> Vec<Item>) -> Vec<Effect> {
    let items = build(s);
    step_checked(s, dt_ms, items)
}

fn tx_item(s: &State, who: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&who).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer: who,
        nonce,
        body,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IsolationSnapshot {
    bystander: Amount,
    treasury: Amount,
    rule: [Amount; 11],
    house_cash: Amount,
    house_won: Amount,
    house_paid: Amount,
    fwd_maker: Amount,
    fwd_bank: Amount,
    fwd_pot: Amount,
    rewards: Amount,
    total: Amount,
}

impl IsolationSnapshot {
    fn of(s: &State, bystander: AccountId) -> Self {
        Self {
            bystander: s.accounts.get(&bystander).map_or(0, |a| a.mine),
            treasury: s.accounts.get(&treasury()).map_or(0, |a| a.mine),
            rule: s.rule,
            house_cash: s.house.cash,
            house_won: s.house.won,
            house_paid: s.house.paid,
            fwd_maker: s.forward.maker,
            fwd_bank: s.forward.bank.mine,
            fwd_pot: s.forward.pot,
            rewards: s.rewards,
            total: total_mine(s),
        }
    }
}

#[test]
fn d304_genesis_funding_splits_and_exposure_caps() {
    let p = settled_params();
    assert_eq!(p.all_mine + p.house.allocation, 1_000_000_000 * MINE);
    assert_eq!(p.house.allocation, 40_000_000 * MINE);
    assert_eq!(p.pool_mine, 35_000_000 * MINE);
    assert_eq!(p.spot_liquidity_mine, 25_000_000 * MINE);
    assert_eq!(p.investors_mine, 300_000_000 * MINE);
    assert_eq!(p.team_mine, 300_000_000 * MINE);
    assert_eq!(p.mined_cap, 150_000_000 * MINE);

    // EDGE house scaled thresholds & caps.
    assert_eq!(p.house.tier2_from, 13_333_334 * MINE);
    assert_eq!(p.house.tier3_from, 40_000_000 * MINE);
    assert_eq!(p.house.floor, 2_000_000 * MINE);
    assert_eq!(p.house.k_min, 700_000 * MINE);

    // NDF house scaled allocation & exposure caps.
    assert_eq!(p.forward.maker_mine, 10_500_000 * MINE);
    assert_eq!(p.forward.bank_mine, 1_750_000 * MINE);
    assert_eq!(p.forward.reward_mine, 1_750_000 * MINE);
    assert_eq!(p.forward.depth_least, 350_000 * MINE);
    assert_eq!(p.forward.depth_most, 1_750_000 * MINE);
    assert_eq!(p.forward.position_bps, 200);
    assert_eq!(p.forward.open_cap_bps, 5_000);
    assert_eq!(p.forward.trade_cap_bps, 1_000);

    let s = State::genesis(p).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants hold");
    assert_eq!(s.house.cash, 40_000_000 * MINE);
    assert_eq!(s.house.status, VaultStatus::Active);
    assert_eq!(s.forward.vault_status, VaultStatus::Active);
    assert_eq!(s.forward.vault_allocation, 10_500_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Liquidity), 25_000_000 * MINE);
    assert_eq!(
        s.rule_balance(RuleAccount::MarketReserve),
        21_000_000 * MINE
    );
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300_000_000 * MINE);
}

#[test]
fn ndf_exposure_caps_and_trade_cap_refuse_over_limit() {
    let mut p = settled_params();
    p.forward.maker_mine = 10_000 * MINE;
    p.forward.bank_mine = 2_000 * MINE;
    p.forward.reward_mine = 0;
    p.forward.depth_least = 1_000 * MINE;
    p.forward.depth_most = 2_000 * MINE;
    p.forward.k_min = 1_000 * MINE;
    p.forward.position_bps = 200; // 2% of capacity
    p.forward.open_cap_bps = 500; // 5% of capacity
    p.forward.trade_cap_bps = 1_000; // 10% of total backing
    p.pool_mine = 12_000 * MINE;
    p.all_mine =
        p.pool_mine + p.spot_liquidity_mine + 2 * p.mined_cap + p.investors_mine + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    let alice = u(1);
    fund_account(&mut s, alice, 50_000 * MINE);

    // 1. Per-trade cap on FwdOpen (10% of 12,000 MINE total backing = 1,200 MINE).
    let before = s.clone();
    let fx = step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            alice,
            TxBody::FwdOpen {
                side: Side::Buy,
                mine: 1_500 * MINE,
                least: 0,
            },
        )]
    });
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::FwdLimit,
                ..
            }
        )),
        "trade above trade_cap_bps must be refused with FwdLimit: {fx:?}"
    );
    assert_eq!(s.accounts[&alice].mine, before.accounts[&alice].mine);
    assert_eq!(s.forward.pot, before.forward.pot);

    // 2. Per-position cap on FwdHouseOpen (2% of maker equity 9,000 MINE = 180 MINE).
    let cap = mine_kernel::forward::capacity(&s);
    let max_one = (cap * 200) / 10_000;
    let fx = step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            alice,
            fwd_open_ob(0, Side::Buy, 100 * MINE, max_one + 1),
        )]
    });
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::FwdLimit,
            ..
        }
    )));
    assert!(s.fwd_obligations.is_empty());

    // 3. Aggregate open-interest cap on FwdHouseOpen (5% = 450 MINE -> two 180s fit, third refuses).
    for id in 0..2 {
        let fx = step_with(&mut s, 1_000, |s| {
            vec![tx_item(
                s,
                alice,
                fwd_open_ob(id, Side::Buy, 100 * MINE, max_one),
            )]
        });
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
            "obligation {id} within cap should succeed: {fx:?}"
        );
    }
    let fx = step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            alice,
            fwd_open_ob(2, Side::Buy, 100 * MINE, max_one),
        )]
    });
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::FwdLimit,
                ..
            }
        )),
        "third obligation exceeds open_cap_bps: {fx:?}"
    );
    assert_eq!(s.fwd_obligations.len(), 2);
}

#[test]
fn edge_house_wind_down_and_retire_with_open_claims() {
    let mut p = settled_params();
    p.house.allocation = 100 * MINE;
    p.house.tier2_from = 34 * MINE;
    p.house.tier3_from = 100 * MINE;
    p.house.floor = 5 * MINE;
    p.house.k_min = 100 * MINE;
    p.house.book_bps = 10_000;
    p.house.casino_hour_bps = 10_000;
    p.house.table_hour_bps = 10_000;
    p.house.table_open_bps = 10_000;
    p.house.open_bps = 10_000;

    let mut s = State::genesis(p).expect("genesis");
    s.opened.tables_day = 1;
    let (alice, bob, sponsor) = (u(1), u(2), u(3));
    fund_account(&mut s, alice, 500 * MINE);
    fund_account(&mut s, bob, 500 * MINE);
    fund_account(&mut s, sponsor, 500 * MINE);

    // Open and settle round 0 (alice, profit 80 -> pays 80 from 100, leaving 20 cash), then
    // advance an hour for A2 hourly cap and settle round 1 (bob, profit 50 -> pays 20, queues 30),
    // then advance an hour and open round 2 (alice, stays open across wind-down).
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            alice,
            house_bet(0, ROULETTE, 10 * MINE, 80 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(0, 90 * MINE)]);
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            bob,
            house_bet(1, ROULETTE, 10 * MINE, 50 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(1, 60 * MINE)]);
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            alice,
            house_bet(2, ROULETTE, 10 * MINE, 40 * MINE, 0),
        )]
    });
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.house.queue_debt, 30 * MINE);
    assert_eq!(s.house_queue.len(), 1);
    assert_eq!(s.house_rounds.len(), 1);

    // Begin wind-down.
    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseWindDown)]);
    assert!(fx.contains(&Effect::HouseWindDown));
    assert_eq!(s.house.status, VaultStatus::WindingDown);

    // New bet is refused during wind-down.
    let fx = step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            bob,
            house_bet(3, ROULETTE, 10 * MINE, 10 * MINE, 0),
        )]
    });
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::HouseShut,
            ..
        }
    )));

    // Retiring while round 2 is still open is refused.
    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseRetire)]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::HouseShut,
            ..
        }
    )));
    assert_eq!(s.house.status, VaultStatus::WindingDown);

    // Settle open round 2 as a win -> Alice gets her 10 MINE stake back immediately, 40 MINE profit
    // joins queue behind Bob's 30 MINE!
    let alice_before = s.accounts[&alice].mine;
    step_checked(&mut s, 1_000, vec![house_settle(2, 50 * MINE)]);
    assert_eq!(s.accounts[&alice].mine, alice_before + 10 * MINE);
    assert_eq!(s.house.queue_debt, 70 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    // Now retire WITH 70 MINE of unpaid queued claims!
    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseRetire)]);
    assert!(fx.contains(&Effect::HouseRetired));
    assert_eq!(s.house.status, VaultStatus::Retired);
    assert_eq!(s.house.queue_debt, 70 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    // Re-enabling a game or re-winding-down is refused forever.
    let fx = step_checked(
        &mut s,
        1_000,
        vec![
            Item::Chain(ChainInput::HouseGame {
                game: ROULETTE,
                on: true,
            }),
            Item::Chain(ChainInput::HouseWindDown),
        ],
    );
    assert_eq!(
        fx.iter()
            .filter(|e| matches!(
                e,
                Effect::Refused {
                    why: Refusal::HouseShut,
                    ..
                }
            ))
            .count(),
        2
    );

    // Late funding after retirement drains the queue strictly FIFO (Bob's 30 first, then 15 of Alice's 40).
    let bob_before = s.accounts[&bob].mine;
    let alice_before = s.accounts[&alice].mine;
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(s, sponsor, TxBody::HouseFund { amount: 45 * MINE })]
    });
    assert_eq!(s.accounts[&bob].mine, bob_before + 30 * MINE);
    assert_eq!(s.accounts[&alice].mine, alice_before + 15 * MINE);
    assert_eq!(s.house.queue_debt, 25 * MINE);
    assert_eq!(s.house.cash, 0);

    // Final top-up clears Alice's remaining 25 and leaves 5 MINE free cash.
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(s, sponsor, TxBody::HouseFund { amount: 30 * MINE })]
    });
    assert_eq!(s.accounts[&alice].mine, alice_before + 40 * MINE);
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.cash, 5 * MINE);
    assert_eq!(s.house.status, VaultStatus::Retired);
}

#[test]
fn ndf_house_wind_down_and_retire_with_open_claims() {
    let mut p = settled_params();
    p.forward.maker_mine = 2_000 * MINE;
    p.forward.bank_mine = 500 * MINE;
    p.forward.reward_mine = 0;
    p.forward.depth_least = 1_000 * MINE;
    p.forward.depth_most = 1_000 * MINE;
    p.forward.maker_most_bps = 5_000;
    p.forward.life_days = 5;
    p.forward.day_ms = 60_000;
    p.forward.k_min = 3_000 * MINE;
    p.forward.position_bps = 10_000;
    p.forward.open_cap_bps = 10_000;
    p.forward.trade_cap_bps = 10_000;
    p.pool_mine = 2_500 * MINE;
    p.all_mine =
        p.pool_mine + p.spot_liquidity_mine + 2 * p.mined_cap + p.investors_mine + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    let (alice, bob, sponsor) = (u(1), u(2), u(3));
    fund_account(&mut s, alice, 5_000 * MINE);
    fund_account(&mut s, bob, 5_000 * MINE);
    fund_account(&mut s, sponsor, 5_000 * MINE);

    // Free maker backing after genesis pool (1,000 MINE in pool_in) is 1,000 MINE.
    let free_maker = s.forward.maker;
    assert_eq!(free_maker, 1_000 * MINE);

    // Open two NDF house obligations whose combined profit exceeds free maker + pool return.
    step_with(&mut s, 1_000, |s| {
        vec![
            tx_item(
                s,
                alice,
                fwd_open_ob(0, Side::Buy, 100 * MINE, 1_500 * MINE),
            ),
            tx_item(s, bob, fwd_open_ob(1, Side::Sell, 100 * MINE, 1_200 * MINE)),
        ]
    });
    // Settle ob 0 as max win (1,500 profit): pays 1,000 free maker, queues 500 for Alice.
    // Alice's 100 margin returns immediately in full!
    let alice_before = s.accounts[&alice].mine;
    step_checked(&mut s, 1_000, vec![fwd_settle_ob(0, 1_600 * MINE)]);
    assert_eq!(s.accounts[&alice].mine, alice_before + 1_100 * MINE);
    assert_eq!(s.forward.maker, 0);
    assert_eq!(s.forward.queue_debt, 500 * MINE);

    // Begin NDF house wind-down.
    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::FwdWindDown)]);
    assert!(fx.contains(&Effect::FwdWindDown));
    assert_eq!(s.forward.vault_status, VaultStatus::WindingDown);

    // New AMM open and new obligation open are refused during wind-down.
    let fx = step_with(&mut s, 1_000, |s| {
        vec![
            tx_item(
                s,
                alice,
                TxBody::FwdOpen {
                    side: Side::Buy,
                    mine: 10 * MINE,
                    least: 0,
                },
            ),
            tx_item(s, bob, fwd_open_ob(2, Side::Buy, 10 * MINE, 10 * MINE)),
        ]
    });
    assert_eq!(
        fx.iter()
            .filter(|e| matches!(
                e,
                Effect::Refused {
                    why: Refusal::FwdShut,
                    ..
                }
            ))
            .count(),
        2
    );

    // Settle open obligation 1 as max win (1,200 profit): Bob's 100 margin returns immediately;
    // all 1,200 profit queues behind Alice's 500. Total queue debt = 1,700 MINE.
    let bob_before = s.accounts[&bob].mine;
    step_checked(&mut s, 1_000, vec![fwd_settle_ob(1, 1_300 * MINE)]);
    assert_eq!(s.accounts[&bob].mine, bob_before + 100 * MINE);
    assert_eq!(s.forward.queue_debt, 1_700 * MINE);

    // Advance past contract expiry (5 compressed days): contract settles, does NOT relist during
    // wind-down, and its 1,000 MINE pot returns to maker and IMMEDIATELY drains queue FIFO!
    // Alice gets her full 500 MINE, Bob gets 500 of his 1,200 MINE -> 700 MINE remains queued!
    let alice_mid = s.accounts[&alice].mine;
    let bob_mid = s.accounts[&bob].mine;
    step_checked(&mut s, 6 * 60_000, vec![]);
    assert!(!s.forward.open, "contract must not relist during wind-down");
    assert_eq!(s.accounts[&alice].mine, alice_mid + 500 * MINE);
    assert_eq!(s.accounts[&bob].mine, bob_mid + 500 * MINE);
    assert_eq!(s.forward.queue_debt, 700 * MINE);
    assert_eq!(s.forward.maker, 0);

    // Retire NDF vault WITH 700 MINE still owed in the FIFO queue!
    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::FwdRetire)]);
    assert!(fx.contains(&Effect::FwdRetired));
    assert_eq!(s.forward.vault_status, VaultStatus::Retired);
    assert_eq!(s.forward.queue_debt, 700 * MINE);

    // Late external funding after retirement drains Bob's remaining 700 MINE strictly FIFO.
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(s, sponsor, TxBody::FwdFund { amount: 750 * MINE })]
    });
    assert_eq!(s.accounts[&bob].mine, bob_mid + 1_200 * MINE);
    assert_eq!(s.forward.queue_debt, 0);
    assert_eq!(s.forward.maker, 50 * MINE);
    assert_eq!(s.forward.vault_status, VaultStatus::Retired);
}

#[test]
fn scenario_sim_edge_house_win_streak_and_recovery() {
    let mut p = settled_params();
    p.house.allocation = 1_000 * MINE;
    p.house.tier2_from = 300 * MINE;
    p.house.tier3_from = 900 * MINE;
    p.house.floor = 100 * MINE;
    p.house.k_min = 500 * MINE;
    p.house.book_bps = 10_000;
    p.house.casino_hour_bps = 10_000;
    p.house.table_hour_bps = 10_000;
    p.house.table_open_bps = 10_000;
    p.house.open_bps = 10_000;

    let mut s = State::genesis(p).expect("genesis");
    s.opened.tables_day = 1;
    let (holder, w1, w2, w3, loser, bystander) = (u(1), u(2), u(3), u(4), u(5), u(6));
    for acc in [holder, w1, w2, w3, loser, bystander] {
        fund_account(&mut s, acc, 10_000 * MINE);
    }
    let iso0 = IsolationSnapshot::of(&s, bystander);

    // Day 0: holder places a losing bet that credits eligible EDGE so holder shares once queue clears.
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            holder,
            house_bet(0, ROULETTE, 100 * MINE, 100 * MINE, 20 * MINE),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(0, 0)]);
    // Roll into day 2 so holder's EDGE activates (pending day 0 -> eligible at day 1 close).
    step_checked(&mut s, DAY, vec![]);
    step_checked(&mut s, DAY, vec![]);
    assert!(s.house.supply >= 20 * MINE);
    let committed_before_streak = s.house.committed;

    // Sustained player win streak: 3 big winners exhaust all house cash and build a 2-deep FIFO queue!
    // House cash is ~1,000 + 100 (less any day-0 close distribution). Settle across hours so each
    // bet fits inside A1..A4 caps.
    let cash_start = s.house.cash;
    let p1 = cash_start - 100 * MINE; // leaves 100 cash
    let p2 = 300 * MINE; // pays 100, queues 200
    let p3 = 250 * MINE; // pays 0, queues 250
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(s, w1, house_bet(1, ROULETTE, 50 * MINE, p1, 0))]
    });
    step_checked(&mut s, 1_000, vec![house_settle(1, 50 * MINE + p1)]);
    let w2_before = s.accounts[&w2].mine;
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(s, w2, house_bet(2, ROULETTE, 50 * MINE, p2, 0))]
    });
    step_checked(&mut s, 1_000, vec![house_settle(2, 50 * MINE + p2)]);
    let w3_before = s.accounts[&w3].mine;
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(s, w3, house_bet(3, ROULETTE, 50 * MINE, p3, 0))]
    });
    step_checked(&mut s, 1_000, vec![house_settle(3, 50 * MINE + p3)]);
    // Stakes returned immediately & in full even when cash == 0.
    // w2 spent 50 stake and got 50 stake + 100 profit back -> net +100.
    // w3 spent 50 stake and got 50 stake + 0 profit back -> net 0.
    assert_eq!(s.accounts[&w2].mine, w2_before + 100 * MINE);
    assert_eq!(s.accounts[&w3].mine, w3_before);
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.house.queue_debt, 450 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    // Partial recovery day: loser loses 300 MINE -> drains w2's 200 FIRST, then 100 of w3's 250.
    // Daily close MUST distribute 0 to EDGE holders because 150 MINE is still queued!
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            loser,
            house_bet(4, ROULETTE, 300 * MINE, 300 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(4, 0)]);
    assert_eq!(s.accounts[&w2].mine, w2_before + 300 * MINE); // full 300 profit net
    assert_eq!(s.accounts[&w3].mine, w3_before + 100 * MINE); // 100 of 250 profit net
    assert_eq!(s.house.queue_debt, 150 * MINE);
    assert_eq!(s.house.cash, 0);

    let committed_mid = s.house.committed;
    step_checked(&mut s, DAY, vec![]);
    assert_eq!(
        s.house.committed, committed_mid,
        "holders must receive 0 while queue_debt > 0"
    );

    // Full recovery: loser loses 1,200 MINE -> pays w3's remaining 150 first, rebuilds cash to 1,050,
    // then next daily close resumes distributing earnings to EDGE holders!
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            loser,
            house_bet(5, ROULETTE, 500 * MINE, 500 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(5, 0)]);
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            loser,
            house_bet(6, ROULETTE, 350 * MINE, 350 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(6, 0)]);
    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            loser,
            house_bet(7, ROULETTE, 350 * MINE, 350 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(7, 0)]);
    assert_eq!(s.accounts[&w3].mine, w3_before + 250 * MINE); // full 250 profit net
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.cash, 1_050 * MINE);

    step_checked(&mut s, DAY, vec![]);
    assert!(
        s.house.committed > committed_before_streak,
        "distributions must resume after queue clears and equity recovers"
    );

    // Zero contagion check across the entire stress + recovery simulation.
    let iso1 = IsolationSnapshot::of(&s, bystander);
    assert_eq!(iso1.bystander, iso0.bystander);
    assert_eq!(iso1.treasury, iso0.treasury);
    assert_eq!(iso1.rule, iso0.rule);
    assert_eq!(iso1.fwd_maker, iso0.fwd_maker);
    assert_eq!(iso1.fwd_bank, iso0.fwd_bank);
    assert_eq!(iso1.fwd_pot, iso0.fwd_pot);
    assert_eq!(iso1.rewards, iso0.rewards);
    assert_eq!(iso1.total, iso0.total);
}

#[test]
fn scenario_sim_ndf_house_win_streak_and_recovery() {
    let mut p = settled_params();
    p.forward.maker_mine = 2_000 * MINE;
    p.forward.bank_mine = 500 * MINE;
    p.forward.reward_mine = 0;
    p.forward.depth_least = 1_000 * MINE;
    p.forward.depth_most = 1_000 * MINE;
    p.forward.maker_most_bps = 5_000;
    p.forward.k_min = 2_000 * MINE;
    p.forward.position_bps = 10_000;
    p.forward.open_cap_bps = 10_000;
    p.forward.trade_cap_bps = 10_000;
    p.pool_mine = 2_500 * MINE;
    p.all_mine =
        p.pool_mine + p.spot_liquidity_mine + 2 * p.mined_cap + p.investors_mine + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    let (w1, w2, trader, bystander) = (u(1), u(2), u(3), u(4));
    for acc in [w1, w2, trader, bystander] {
        fund_account(&mut s, acc, 10_000 * MINE);
    }
    let iso0 = IsolationSnapshot::of(&s, bystander);

    // Run of trader wins exhausts 1,000 MINE free maker cash and queues 2 claims FIFO (400 + 300).
    step_with(&mut s, 1_000, |s| {
        vec![
            tx_item(s, w1, fwd_open_ob(0, Side::Buy, 100 * MINE, 1_400 * MINE)),
            tx_item(s, w2, fwd_open_ob(1, Side::Sell, 100 * MINE, 300 * MINE)),
        ]
    });
    let w1_before = s.accounts[&w1].mine;
    let w2_before = s.accounts[&w2].mine;
    step_checked(
        &mut s,
        1_000,
        vec![fwd_settle_ob(0, 1_500 * MINE), fwd_settle_ob(1, 400 * MINE)],
    );
    // Margins returned immediately; profit queued FIFO.
    assert_eq!(s.accounts[&w1].mine, w1_before + 1_100 * MINE);
    assert_eq!(s.accounts[&w2].mine, w2_before + 100 * MINE);
    assert_eq!(s.forward.maker, 0);
    assert_eq!(s.forward.queue_debt, 700 * MINE);

    // Recovery via AMM trading fee + losing obligations: every wei of fee & loss drains w1 FIRST!
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            trader,
            TxBody::FwdOpen {
                side: Side::Buy,
                mine: 400 * MINE,
                least: 0,
            },
        )]
    });
    // Fee (~1 MINE) went straight to w1's FIFO claim; maker remains 0 while queue_debt > 0.
    assert!(s.accounts[&w1].mine > w1_before + 1_100 * MINE);
    assert_eq!(s.accounts[&w2].mine, w2_before + 100 * MINE);
    assert_eq!(s.forward.maker, 0);

    // Losing obligation of 900 MINE clears w1, clears w2, and rebuilds free maker backing!
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            trader,
            fwd_open_ob(2, Side::Sell, 900 * MINE, 100 * MINE),
        )]
    });
    step_checked(&mut s, 1_000, vec![fwd_settle_ob(2, 0)]);
    assert_eq!(s.accounts[&w1].mine, w1_before + 1_500 * MINE);
    assert_eq!(s.accounts[&w2].mine, w2_before + 400 * MINE);
    assert_eq!(s.forward.queue_debt, 0);
    assert!(s.forward.maker > 200 * MINE);

    // Zero contagion to EDGE house, bystander, treasury, or any rule account.
    let iso1 = IsolationSnapshot::of(&s, bystander);
    assert_eq!(iso1.bystander, iso0.bystander);
    assert_eq!(iso1.treasury, iso0.treasury);
    assert_eq!(iso1.rule, iso0.rule);
    assert_eq!(iso1.house_cash, iso0.house_cash);
    assert_eq!(iso1.house_won, iso0.house_won);
    assert_eq!(iso1.house_paid, iso0.house_paid);
    assert_eq!(iso1.total, iso0.total);
}

#[derive(Clone, Debug)]
enum EdgeAction {
    BetAndSettle {
        player: u8,
        stake_mine: u64,
        profit_mine: u64,
        win_bps: u16, // 0 = full loss, 10_000 = stake back, >10_000 = win up to stake+profit
    },
    Fund {
        amount_mine: u64,
    },
    RollDay,
}

fn edge_action_strategy() -> impl Strategy<Value = EdgeAction> {
    prop_oneof![
        7 => (0u8..3, 1u64..20, 1u64..40, 0u16..20_000).prop_map(
            |(player, stake_mine, profit_mine, win_bps)| EdgeAction::BetAndSettle {
                player,
                stake_mine,
                profit_mine,
                win_bps,
            }
        ),
        1 => (1u64..30).prop_map(|amount_mine| EdgeAction::Fund { amount_mine }),
        2 => Just(EdgeAction::RollDay),
    ]
}

#[derive(Clone, Debug)]
enum NdfAction {
    Obligation {
        trader: u8,
        margin_mine: u64,
        profit_mine: u64,
        win_bps: u16,
    },
    AmmOpen {
        trader: u8,
        buy: bool,
        mine: u64,
    },
    Fund {
        amount_mine: u64,
    },
}

fn ndf_action_strategy() -> impl Strategy<Value = NdfAction> {
    prop_oneof![
        6 => (0u8..3, 1u64..20, 1u64..30, 0u16..20_000).prop_map(
            |(trader, margin_mine, profit_mine, win_bps)| NdfAction::Obligation {
                trader,
                margin_mine,
                profit_mine,
                win_bps,
            }
        ),
        2 => (0u8..3, any::<bool>(), 2u64..15).prop_map(|(trader, buy, mine)| NdfAction::AmmOpen {
            trader,
            buy,
            mine,
        }),
        2 => (1u64..25).prop_map(|amount_mine| NdfAction::Fund { amount_mine }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn proptest_edge_house_no_contagion_fifo_stake_first_conservation(
        actions in prop::collection::vec(edge_action_strategy(), 1..40)
    ) {
        let mut p = settled_params();
        p.house.allocation = 50 * MINE;
        p.house.tier2_from = 20 * MINE;
        p.house.tier3_from = 40 * MINE;
        p.house.floor = 5 * MINE;
        p.house.k_min = 200 * MINE;
        p.house.book_bps = 10_000;
        p.house.casino_hour_bps = 10_000;
        p.house.table_hour_bps = 10_000;
        p.house.table_open_bps = 10_000;
        p.house.open_bps = 10_000;

        let mut s = State::genesis(p).expect("genesis");
        s.opened.tables_day = 1;
        let players = [u(1), u(2), u(3)];
        let bystander = u(9);
        for acc in players.into_iter().chain([bystander]) {
            fund_account(&mut s, acc, 5_000 * MINE);
        }
        let iso0 = IsolationSnapshot::of(&s, bystander);

        for action in actions {
            match action {
                EdgeAction::BetAndSettle { player, stake_mine, profit_mine, win_bps } => {
                    let who = players[player as usize];
                    let stake = Amount::from(stake_mine) * MINE;
                    let max_profit = Amount::from(profit_mine) * MINE;
                    let round = s.house.next_round;
                    let fx_bet = step_with(
                        &mut s,
                        1_000, |s|
                        vec![tx_item(s, who, house_bet(round, ROULETTE, stake, max_profit, stake / 20))],
                    );
                    if fx_bet.iter().any(|e| matches!(e, Effect::Refused { .. })) {
                        continue;
                    }
                    let returned = if win_bps <= 10_000 {
                        (stake * Amount::from(win_bps)) / 10_000
                    } else {
                        stake + (max_profit * Amount::from(win_bps - 10_000)) / 10_000
                    };
                    let bal_before = s.accounts[&who].mine;
                    let head_before = s.house.queue_head;
                    let fx_settle = step_checked(&mut s, 1_000, vec![house_settle(round, returned)]);
                    // Property 2: stake always returns immediately and in full up to returned.min(stake).
                    let min_immediate = returned.min(stake);
                    prop_assert!(
                        s.accounts[&who].mine >= bal_before + min_immediate,
                        "player stake must return immediately and in full"
                    );
                    // Property 3: any queue payments must be strictly monotonic from queue_head.
                    let mut expected_head = head_before;
                    for e in &fx_settle {
                        if let Effect::HouseQueuePaid { entry, .. } = e {
                            prop_assert!(*entry >= expected_head);
                            expected_head = *entry;
                        }
                    }
                }
                EdgeAction::Fund { amount_mine } => {
                    let who = players[0];
                    let amount = Amount::from(amount_mine) * MINE;
                    step_with(&mut s, 1_000, |s| vec![tx_item(s, who, TxBody::HouseFund { amount })]);
                }
                EdgeAction::RollDay => {
                    let debt_before = s.house.queue_debt;
                    let committed_before = s.house.committed;
                    step_checked(&mut s, DAY, vec![]);
                    // Property 5: no holder distribution while queue_debt > 0.
                    if debt_before > 0 {
                        prop_assert_eq!(s.house.committed, committed_before);
                    }
                }
            }
            // Property 1 & 3 & Conservation after EVERY block.
            let iso = IsolationSnapshot::of(&s, bystander);
            prop_assert_eq!(iso.bystander, iso0.bystander);
            prop_assert_eq!(iso.treasury, iso0.treasury);
            prop_assert_eq!(iso.rule, iso0.rule);
            prop_assert_eq!(iso.fwd_maker, iso0.fwd_maker);
            prop_assert_eq!(iso.fwd_bank, iso0.fwd_bank);
            prop_assert_eq!(iso.fwd_pot, iso0.fwd_pot);
            prop_assert_eq!(iso.rewards, iso0.rewards);
            prop_assert_eq!(iso.total, iso0.total);
            prop_assert!(s.house.queue_debt == 0 || s.house.cash == 0);
        }
    }

    #[test]
    fn proptest_ndf_house_no_contagion_fifo_margin_first_conservation(
        actions in prop::collection::vec(ndf_action_strategy(), 1..40)
    ) {
        let mut p = settled_params();
        p.forward.maker_mine = 200 * MINE;
        p.forward.bank_mine = 50 * MINE;
        p.forward.reward_mine = 0;
        p.forward.depth_least = 100 * MINE;
        p.forward.depth_most = 100 * MINE;
        p.forward.k_min = 200 * MINE;
        p.forward.position_bps = 10_000;
        p.forward.open_cap_bps = 10_000;
        p.forward.trade_cap_bps = 10_000;
        p.pool_mine = 250 * MINE;
        p.all_mine = p.pool_mine
            + p.spot_liquidity_mine
            + 2 * p.mined_cap
            + p.investors_mine
            + p.team_mine;

        let mut s = State::genesis(p).expect("genesis");
        let traders = [u(1), u(2), u(3)];
        let bystander = u(9);
        for acc in traders.into_iter().chain([bystander]) {
            fund_account(&mut s, acc, 5_000 * MINE);
        }
        let iso0 = IsolationSnapshot::of(&s, bystander);

        for action in actions {
            match action {
                NdfAction::Obligation { trader, margin_mine, profit_mine, win_bps } => {
                    let who = traders[trader as usize];
                    let margin = Amount::from(margin_mine) * MINE;
                    let max_profit = Amount::from(profit_mine) * MINE;
                    let id = s.forward.next_obligation;
                    let fx_open = step_with(
                        &mut s,
                        1_000, |s|
                        vec![tx_item(s, who, fwd_open_ob(id, Side::Buy, margin, max_profit))],
                    );
                    if fx_open.iter().any(|e| matches!(e, Effect::Refused { .. })) {
                        continue;
                    }
                    let returned = if win_bps <= 10_000 {
                        (margin * Amount::from(win_bps)) / 10_000
                    } else {
                        margin + (max_profit * Amount::from(win_bps - 10_000)) / 10_000
                    };
                    let bal_before = s.accounts[&who].mine;
                    let head_before = s.forward.queue_head;
                    let fx_settle = step_checked(&mut s, 1_000, vec![fwd_settle_ob(id, returned)]);
                    // Property 2: trader's own margin always returns immediately and in full.
                    let min_immediate = returned.min(margin);
                    prop_assert!(
                        s.accounts[&who].mine >= bal_before + min_immediate,
                        "trader margin must return immediately and in full"
                    );
                    // Property 3: FIFO payout order.
                    let mut expected_head = head_before;
                    for e in &fx_settle {
                        if let Effect::FwdQueuePaid { entry, .. } = e {
                            prop_assert!(*entry >= expected_head);
                            expected_head = *entry;
                        }
                    }
                }
                NdfAction::AmmOpen { trader, buy, mine } => {
                    let who = traders[trader as usize];
                    let side = if buy { Side::Buy } else { Side::Sell };
                    step_with(
                        &mut s,
                        1_000, |s|
                        vec![tx_item(s,
                            who,
                            TxBody::FwdOpen {
                                side,
                                mine: Amount::from(mine) * MINE,
                                least: 0,
                            },
                        )],
                    );
                }
                NdfAction::Fund { amount_mine } => {
                    let who = traders[0];
                    step_with(
                        &mut s,
                        1_000, |s|
                        vec![tx_item(s,
                            who,
                            TxBody::FwdFund {
                                amount: Amount::from(amount_mine) * MINE,
                            },
                        )],
                    );
                }
            }
            // Property 1 & 3 & Conservation after EVERY block.
            let iso = IsolationSnapshot::of(&s, bystander);
            prop_assert_eq!(iso.bystander, iso0.bystander);
            prop_assert_eq!(iso.treasury, iso0.treasury);
            prop_assert_eq!(iso.rule, iso0.rule);
            prop_assert_eq!(iso.house_cash, iso0.house_cash);
            prop_assert_eq!(iso.house_won, iso0.house_won);
            prop_assert_eq!(iso.house_paid, iso0.house_paid);
            prop_assert_eq!(iso.total, iso0.total);
            prop_assert!(s.forward.queue_debt == 0 || s.forward.maker == 0);
        }
    }
}
