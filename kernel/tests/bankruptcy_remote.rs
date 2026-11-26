//! Bankruptcy-remote guarantees for BOTH houses under D-304, D-305, and D-307
//! (`docs/build/BANKRUPTCY-REMOTE.md`, `docs/build/TRADE-SPLIT.md`):
//! - **EDGE house** (`State::house`, 40M MINE genesis allocation)
//! - **PERP house** (`PERP_BUSINESS_ID = BusinessId(1)`, 35M MINE genesis allocation; sole trading house)
//! - **NDF passive AMM** (`State::forward`, 10M MINE genesis seed; zero house obligations)
//!
//! Guarantees verified:
//! 1. **Segregated backing (no contagion):** no sequence of bets, trades, or settlements can move
//!    any other pool (treasury, team, investors, faucet, bots, market reserve, spot liquidity,
//!    MM guard, the other house, or any bystander account) by even 1 wei.
//! 2. **Player's/trader's own money first:** stake or margin always returns immediately and in full
//!    on any win; only profit is subject to house backing.
//! 3. **FIFO claims queue before fees and distributions:** unpaid profit enters a public FIFO queue
//!    drained oldest-first by every unit of future house income before any pool-funded external fee
//!    payable or holder distribution.
//! 4. **Exposure caps:** per-bet / per-obligation / open-interest / per-trade limits scale to backing.
//! 5. **Wind-down & retirement:** irreversible `Active -> WindingDown -> Retired`; open FIFO claims
//!    survive retirement untouched and drain strictly FIFO on late funding.
//! 6. **Scenario sims & property tests:** sustained win streak -> insolvency queue -> recovery.

mod common;

use common::{treasury, u, DAY, GENESIS_MS};
use mine_kernel::biz::{
    AcceptTerms, AttributionFormat, ClaimStyle, FeeLeg, PayeeRef, PoolAdmin, PoolCall, PoolState,
    ProductEntry,
};
use mine_kernel::invariants::{check_block, check_state, total_mine};
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, AccountId, Amount, BlockInputs, ChainInput, Effect, GameId, Item, Params, ProductId,
    Refusal, RuleAccount, Side, State, TableInput, Tx, TxBody, VaultStatus, MINE, PERP_BUSINESS_ID,
};
use proptest::prelude::*;

const ROULETTE: GameId = GameId(100);
const PERP_PROD: ProductId = ProductId(1);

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

fn perp_admit_product(product: ProductId) -> Item {
    Item::Chain(ChainInput::PoolAdmin {
        business: PERP_BUSINESS_ID,
        call: Box::new(PoolAdmin::AdmitProduct {
            entry: ProductEntry {
                product,
                claim_style: ClaimStyle::AtSettle,
                open: true,
                rules_hash: [0xAB; 32],
                attribution: AttributionFormat::Settlement,
            },
        }),
    })
}

fn perp_accept(account: AccountId, product: ProductId, locked: Amount, worst: Amount) -> Item {
    Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::Accept {
            account,
            product,
            terms: AcceptTerms {
                locked,
                worst,
                basis: 0,
                basis_frac: 0,
                long: false,
            },
        },
    })
}

fn perp_settle(obligation: u64, returned: Amount, fees: Vec<FeeLeg>) -> Item {
    Item::Table(TableInput::Pool {
        business: PERP_BUSINESS_ID,
        call: PoolCall::SettleActivity {
            obligation,
            returned,
            fees,
            rake: None,
        },
    })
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
    rule: [Amount; 17],
    house_cash: Amount,
    house_won: Amount,
    house_paid: Amount,
    perp_backing: Amount,
    perp_won: Amount,
    perp_paid: Amount,
    fwd_maker: Amount,
    fwd_bank: Amount,
    fwd_pot: Amount,
    rewards: Amount,
    total: Amount,
}

impl IsolationSnapshot {
    fn of(s: &State, bystander: AccountId) -> Self {
        let perp = s.biz_pools.get(&PERP_BUSINESS_ID);
        Self {
            bystander: s.accounts.get(&bystander).map_or(0, |a| a.mine),
            treasury: s.accounts.get(&treasury()).map_or(0, |a| a.mine),
            rule: s.rule,
            house_cash: s.house.cash,
            house_won: s.house.won,
            house_paid: s.house.paid,
            perp_backing: perp.map_or(0, |p| p.backing),
            perp_won: perp.map_or(0, |p| p.won),
            perp_paid: perp.map_or(0, |p| p.paid),
            fwd_maker: s.forward.maker,
            fwd_bank: s.forward.bank.mine,
            fwd_pot: s.forward.pot,
            rewards: s.rewards,
            total: total_mine(s) + s.supply.burned,
        }
    }
}

#[test]
fn d304_genesis_funding_splits_and_exposure_caps() {
    let p = settled_params();
    assert_eq!(p.all_mine + p.house.allocation, 1_000_000_000 * MINE);
    // Rebalanced 10% Market-Making, Liquidity & Ops bucket (Papertrade zero-bankroll):
    // 0M EDGE + 0M PERP + 10M NDF + 80M Graduation Treasury + 5M MM Guard + 3M Treasury + 2M Bots + 0M Day-0 SPOT.
    assert_eq!(p.house.allocation, 0);
    assert_eq!(p.perp_house_mine, 0);
    assert_eq!(p.spot_genesis_total_mine(), 0);
    assert_eq!(p.pool_mine, 10_000_000 * MINE);
    assert_eq!(p.spot_liquidity_mine, 0);
    assert_eq!(p.grad_treasury_mine, 80_000_000 * MINE);
    assert_eq!(p.mm_guard_mine, 5_000_000 * MINE);
    assert_eq!(p.treasury_genesis_mine, 3_000_000 * MINE);
    assert_eq!(p.bots_genesis_mine, 2_000_000 * MINE);
    assert_eq!(p.investors_mine, 300_000_000 * MINE);
    assert_eq!(p.team_mine, 300_000_000 * MINE);
    assert_eq!(p.mined_cap, 150_000_000 * MINE);
    assert_eq!(p.loss_claim_mine, 50_000_000 * MINE);
    assert_eq!(p.season1_points_mine, 100_000_000 * MINE);

    // EDGE house scaled thresholds & caps (5M LP target, 500 bps table open cap).
    assert_eq!(p.house.lp_target, 5_000_000 * MINE);
    assert_eq!(p.house.tier2_from, 2_500_000 * MINE);
    assert_eq!(p.house.tier3_from, 5_000_000 * MINE);
    assert_eq!(p.house.floor, 250_000 * MINE);
    assert_eq!(p.house.k_min, 5_000 * MINE);
    assert_eq!(p.house.table_open_bps, 500);

    // Passive NDF AMM seed (10M total, Fable V4.2 R17 exposure caps).
    assert_eq!(p.forward.maker_mine, 7_000_000 * MINE);
    assert_eq!(p.forward.bank_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.reward_mine, 1_000_000 * MINE);
    assert_eq!(p.forward.depth_least, 350_000 * MINE);
    assert_eq!(p.forward.depth_most, 1_750_000 * MINE);
    assert_eq!(p.forward.position_bps, 200);
    assert_eq!(p.forward.open_cap_bps, 5_000);
    assert_eq!(p.forward.trade_cap_bps, 1_000);

    let s = State::genesis(p).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants hold");
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.house.status, VaultStatus::Active);
    let perp = &s.biz_pools[&PERP_BUSINESS_ID];
    assert_eq!(perp.backing, 0);
    assert_eq!(perp.manifest.lifecycle.state, PoolState::Active);
    // Drop Graduation RFC: PERP units are earn-only / non-transferable until graduation.
    assert!(!perp.manifest.ownership_asset.transferable);
    assert_eq!(s.forward.vault_status, VaultStatus::Active);
    assert_eq!(s.forward.vault_allocation, 7_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Liquidity), 0);
    assert_eq!(
        s.rule_balance(RuleAccount::GraduationTreasury),
        80_000_000 * MINE
    );
    assert_eq!(s.rule_balance(RuleAccount::MarketMaker), 5_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), 3_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Bots), 2_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::MarketReserve), 1_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), 50_000_000 * MINE);
    assert_eq!(
        s.rule_balance(RuleAccount::Season1Points),
        100_000_000 * MINE
    );
}

#[test]
fn ndf_exposure_caps_and_trade_cap_refuse_over_limit() {
    let mut p = settled_params();
    p.spot_genesis_pool_mine = 0;
    p.forward.maker_mine = 10_000 * MINE;
    p.forward.bank_mine = 2_000 * MINE;
    p.forward.reward_mine = 0;
    p.forward.depth_least = 1_000 * MINE;
    p.forward.depth_most = 2_000 * MINE;
    p.forward.k_min = 1_000 * MINE;
    p.forward.trade_cap_bps = 1_000; // 10% of total backing
    p.pool_mine = 12_000 * MINE;
    p.all_mine = p.pool_mine
        + p.perp_house_mine
        + p.spot_liquidity_mine
        + p.grad_treasury_mine
        + p.mm_guard_mine
        + p.bots_genesis_mine
        + p.treasury_genesis_mine
        + p.mined_cap
        + p.loss_claim_mine
        + p.season1_points_mine
        + p.investors_mine
        + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    let alice = u(1);
    fund_account(&mut s, alice, 50_000 * MINE);

    // 1. Per-trade cap on passive NDF FwdOpen (10% of 12,000 MINE = 1,200 MINE) refuses FwdLimit.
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

    // 2. Under D-307 NDF is a pure passive AMM: FwdHouseOpen is permanently refused with FwdShut.
    let fx = step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            alice,
            TxBody::FwdHouseOpen {
                id: 0,
                side: Side::Buy,
                margin: 100 * MINE,
                max_profit: 100 * MINE,
            },
        )]
    });
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::FwdShut,
            ..
        }
    )));
    assert!(s.fwd_obligations.is_empty());

    // 3. PERP house (BusinessId(1)) enforces exposure caps: obligation_bps = 2% of capacity K.
    step_checked(&mut s, 1_000, vec![perp_admit_product(PERP_PROD)]);
    let cap = mine_kernel::biz::capacity(&s.params, &s.biz_pools[&PERP_BUSINESS_ID]);
    let max_one = (cap * 200) / 10_000;
    let fx = step_checked(
        &mut s,
        1_000,
        vec![perp_accept(alice, PERP_PROD, 100 * MINE, max_one + 1)],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::PoolAdmission,
            ..
        }
    )));
    assert!(s.biz_obligations.is_empty());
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
    p.house_edge_lock_days = 0;
    p.house_max_edge_mint_bps = 0;
    p.house_solvent_streak_days = 0;
    p.daily_fee_mint_cap_per_account = 0;

    let mut s = State::genesis(p).expect("genesis");
    s.opened.tables_day = 1;
    let (alice, bob, sponsor) = (u(1), u(2), u(3));
    fund_account(&mut s, alice, 500 * MINE);
    fund_account(&mut s, bob, 500 * MINE);
    fund_account(&mut s, sponsor, 500 * MINE);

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

    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseWindDown)]);
    assert!(fx.contains(&Effect::HouseWindDown));
    assert_eq!(s.house.status, VaultStatus::WindingDown);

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

    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseRetire)]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::HouseShut,
            ..
        }
    )));
    assert_eq!(s.house.status, VaultStatus::WindingDown);

    let alice_before = s.accounts[&alice].mine;
    step_checked(&mut s, 1_000, vec![house_settle(2, 50 * MINE)]);
    assert_eq!(s.accounts[&alice].mine, alice_before + 10 * MINE);
    assert_eq!(s.house.queue_debt, 70 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    let fx = step_checked(&mut s, 1_000, vec![Item::Chain(ChainInput::HouseRetire)]);
    assert!(fx.contains(&Effect::HouseRetired));
    assert_eq!(s.house.status, VaultStatus::Retired);
    assert_eq!(s.house.queue_debt, 70 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    let bob_before = s.accounts[&bob].mine;
    let alice_before = s.accounts[&alice].mine;
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(s, sponsor, TxBody::HouseFund { amount: 45 * MINE })]
    });
    assert_eq!(s.accounts[&bob].mine, bob_before + 30 * MINE);
    assert_eq!(s.accounts[&alice].mine, alice_before + 15 * MINE);
    assert_eq!(s.house.queue_debt, 25 * MINE);
    assert_eq!(s.house.cash, 0);

    step_with(&mut s, 1_000, |s| {
        vec![tx_item(s, sponsor, TxBody::HouseFund { amount: 30 * MINE })]
    });
    assert_eq!(s.accounts[&alice].mine, alice_before + 40 * MINE);
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.cash, 5 * MINE);
    assert_eq!(s.house.status, VaultStatus::Retired);
}

#[test]
fn perp_house_wind_down_retire_and_fifo_priority_over_pool_funded_fees() {
    let mut p = settled_params();
    p.spot_genesis_pool_mine = 0;
    p.perp_house_mine = 1_000 * MINE;
    p.all_mine = p.pool_mine
        + p.perp_house_mine
        + p.spot_liquidity_mine
        + p.grad_treasury_mine
        + p.mm_guard_mine
        + p.bots_genesis_mine
        + p.treasury_genesis_mine
        + p.mined_cap
        + p.loss_claim_mine
        + p.season1_points_mine
        + p.investors_mine
        + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    let (alice, bob, charlie, sponsor) = (u(1), u(2), u(3), u(4));
    // Widen test pool risk caps so two large wins exhaust the 1,000 MINE test vault, and
    // authorize `sponsor` as the voluntary pool funder for late post-retirement repayment.
    {
        let pool = s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap();
        pool.manifest.risk_policy.obligation_bps = 20_000;
        pool.manifest.risk_policy.long_obligation_bps = 20_000;
        pool.manifest.risk_policy.window_bps = 30_000;
        pool.manifest.risk_policy.open_bps = 30_000;
        pool.manifest.risk_policy.min_capacity = 1;
        pool.manifest.authority.funder = sponsor;
    }
    for acc in [alice, bob, charlie, sponsor] {
        fund_account(&mut s, acc, 5_000 * MINE);
    }
    step_checked(&mut s, 1_000, vec![perp_admit_product(PERP_PROD)]);

    // Open two winning obligations and one losing obligation (used to verify FIFO priority over pool-funded fees).
    step_checked(
        &mut s,
        1_000,
        vec![
            perp_accept(alice, PERP_PROD, 100 * MINE, 1_000 * MINE),
            perp_accept(bob, PERP_PROD, 100 * MINE, 800 * MINE),
            perp_accept(charlie, PERP_PROD, 200 * MINE, 200 * MINE),
        ],
    );
    // Settle ob 0 (alice) for 1,000 profit -> drains all 1,000 backing!
    // Settle ob 1 (bob) for 700 profit -> Bob's 100 margin returns immediately; 700 profit queues FIFO!
    let bob_before = s.accounts[&bob].mine;
    step_checked(
        &mut s,
        1_000,
        vec![
            perp_settle(0, 1_100 * MINE, vec![]),
            perp_settle(1, 800 * MINE, vec![]),
        ],
    );
    assert_eq!(s.accounts[&bob].mine, bob_before + 100 * MINE);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 700 * MINE);

    // Gap 1 check: settling ob 2 (charlie) as a break-even with a pool-funded external fee leg
    // MUST be refused while queue_debt > 0 (pool cannot divert backing ahead of queued winners).
    let ext_payee = PayeeRef {
        kind: 0,
        id: sponsor.0,
    };
    let fx = step_checked(
        &mut s,
        1_000,
        vec![perp_settle(
            2,
            200 * MINE,
            vec![FeeLeg {
                payee: Some(ext_payee),
                amount: 10 * MINE,
            }],
        )],
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::PoolNotFunded,
                ..
            }
        )),
        "pool-funded external payable must be refused while queue_debt > 0: {fx:?}"
    );
    // Settling ob 2 as a 200 MINE loss drains Bob's FIFO queue first (700 -> 500)!
    step_checked(&mut s, 1_000, vec![perp_settle(2, 0, vec![])]);
    assert_eq!(s.accounts[&bob].mine, bob_before + 300 * MINE);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 500 * MINE);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);

    // Wind down PERP pool (emergency may_wind_down is true at genesis).
    let wind_down_epoch = s.epoch;
    step_checked(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::PoolAdmin {
            business: PERP_BUSINESS_ID,
            call: Box::new(PoolAdmin::WindDown {
                epoch: wind_down_epoch,
            }),
        })],
    );
    assert_eq!(
        s.biz_pools[&PERP_BUSINESS_ID].manifest.lifecycle.state,
        PoolState::WindingDown
    );

    // New obligations are refused during wind-down.
    let fx = step_checked(
        &mut s,
        1_000,
        vec![perp_accept(alice, PERP_PROD, 50 * MINE, 50 * MINE)],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::PoolNotActive,
            ..
        }
    )));

    // Gap 2 check: PoolAdmin::Retire succeeds WITH 500 MINE still owed in the FIFO queue!
    step_checked(
        &mut s,
        1_000,
        vec![Item::Chain(ChainInput::PoolAdmin {
            business: PERP_BUSINESS_ID,
            call: Box::new(PoolAdmin::Retire),
        })],
    );
    assert_eq!(
        s.biz_pools[&PERP_BUSINESS_ID].manifest.lifecycle.state,
        PoolState::Retired
    );
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 500 * MINE);

    // Late voluntary PoolFund after retirement drains Bob's remaining 500 MINE strictly FIFO!
    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            sponsor,
            TxBody::PoolFund {
                business: PERP_BUSINESS_ID,
                amount: 550 * MINE,
            },
        )]
    });
    assert_eq!(s.accounts[&bob].mine, bob_before + 800 * MINE);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 50 * MINE);
    assert_eq!(
        s.biz_pools[&PERP_BUSINESS_ID].manifest.lifecycle.state,
        PoolState::Retired
    );
}

#[test]
fn scenario_sim_edge_house_win_streak_and_recovery() {
    let mut p = settled_params();
    p.house.allocation = 1_000 * MINE;
    p.house.lp_target = 0;
    p.house.tier2_from = 300 * MINE;
    p.house.tier3_from = 900 * MINE;
    p.house.floor = 100 * MINE;
    p.house.k_min = 500 * MINE;
    p.house.book_bps = 10_000;
    p.house.casino_hour_bps = 10_000;
    p.house.table_hour_bps = 10_000;
    p.house.table_open_bps = 10_000;
    p.house.open_bps = 10_000;
    p.house_edge_lock_days = 0;
    p.house_max_edge_mint_bps = 0;
    p.house_solvent_streak_days = 0;
    p.daily_fee_mint_cap_per_account = 0;

    let mut s = State::genesis(p).expect("genesis");
    s.opened.tables_day = 1;
    let (holder, w1, w2, w3, loser, bystander) = (u(1), u(2), u(3), u(4), u(5), u(6));
    for acc in [holder, w1, w2, w3, loser, bystander] {
        fund_account(&mut s, acc, 10_000 * MINE);
    }
    let iso0 = IsolationSnapshot::of(&s, bystander);

    step_with(&mut s, 1_000, |s| {
        vec![tx_item(
            s,
            holder,
            house_bet(0, ROULETTE, 100 * MINE, 100 * MINE, 20 * MINE),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(0, 0)]);
    step_checked(&mut s, DAY, vec![]);
    step_checked(&mut s, DAY, vec![]);
    assert!(s.house.supply >= 20 * MINE);
    let distributed_before_streak = s.house.committed + s.house.routed;

    let cash_start = s.house.cash;
    let p1 = cash_start - 100 * MINE;
    let p2 = 300 * MINE;
    let p3 = 250 * MINE;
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
    assert_eq!(s.accounts[&w2].mine, w2_before + 100 * MINE);
    assert_eq!(s.accounts[&w3].mine, w3_before);
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.house.queue_debt, 450 * MINE);
    assert_eq!(s.house_queue.len(), 2);

    step_with(&mut s, 3_600_000, |s| {
        vec![tx_item(
            s,
            loser,
            house_bet(4, ROULETTE, 300 * MINE, 300 * MINE, 0),
        )]
    });
    step_checked(&mut s, 1_000, vec![house_settle(4, 0)]);
    assert_eq!(s.accounts[&w2].mine, w2_before + 300 * MINE);
    assert_eq!(s.accounts[&w3].mine, w3_before + 100 * MINE);
    assert_eq!(s.house.queue_debt, 150 * MINE);
    assert_eq!(s.house.cash, 0);

    let distributed_mid = s.house.committed + s.house.routed;
    step_checked(&mut s, DAY, vec![]);
    assert_eq!(s.house.committed + s.house.routed, distributed_mid);

    for (round, stake) in [(5, 500 * MINE), (6, 350 * MINE), (7, 350 * MINE)] {
        step_with(&mut s, 3_600_000, |s| {
            vec![tx_item(
                s,
                loser,
                house_bet(round, ROULETTE, stake, stake, 0),
            )]
        });
        step_checked(&mut s, 1_000, vec![house_settle(round, 0)]);
    }
    assert_eq!(s.accounts[&w3].mine, w3_before + 250 * MINE);
    assert_eq!(s.house.queue_debt, 0);
    assert_eq!(s.house.cash, 1_050 * MINE);

    step_checked(&mut s, DAY, vec![]);
    assert!(s.house.committed + s.house.routed > distributed_before_streak);

    let iso1 = IsolationSnapshot::of(&s, bystander);
    assert_eq!(iso1.bystander, iso0.bystander);
    assert_eq!(iso1.treasury, iso0.treasury);
    assert_eq!(iso1.rule, iso0.rule);
    assert_eq!(iso1.perp_backing, iso0.perp_backing);
    assert_eq!(iso1.fwd_maker, iso0.fwd_maker);
    assert_eq!(iso1.fwd_bank, iso0.fwd_bank);
    assert_eq!(iso1.fwd_pot, iso0.fwd_pot);
    assert_eq!(iso1.rewards, iso0.rewards);
    assert_eq!(iso1.total, iso0.total);
}

#[test]
fn scenario_sim_perp_house_win_streak_and_recovery() {
    let mut p = settled_params();
    p.spot_genesis_pool_mine = 0;
    p.fee_mint_lock_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    p.perp_lp_target = 0;
    p.perp_house_mine = 2_000 * MINE;
    p.all_mine = p.pool_mine
        + p.perp_house_mine
        + p.spot_liquidity_mine
        + p.grad_treasury_mine
        + p.mm_guard_mine
        + p.bots_genesis_mine
        + p.treasury_genesis_mine
        + p.mined_cap
        + p.loss_claim_mine
        + p.season1_points_mine
        + p.investors_mine
        + p.team_mine;

    let mut s = State::genesis(p).expect("genesis");
    {
        let pool = s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap();
        pool.manifest.risk_policy.obligation_bps = 20_000;
        pool.manifest.risk_policy.long_obligation_bps = 20_000;
        pool.manifest.risk_policy.window_bps = 30_000;
        pool.manifest.risk_policy.open_bps = 30_000;
        pool.manifest.risk_policy.min_capacity = 1;
        pool.manifest.distribution_rule.min_sharing = 1;
    }
    let (holder, w1, w2, loser, bystander) = (u(1), u(2), u(3), u(4), u(5));
    for acc in [holder, w1, w2, loser, bystander] {
        fund_account(&mut s, acc, 10_000 * MINE);
    }
    step_checked(&mut s, 1_000, vec![perp_admit_product(PERP_PROD)]);
    let iso0 = IsolationSnapshot::of(&s, bystander);

    // Day 0: holder loses 500 MINE to PERP house with 500 MINE vault fee -> earns 250 PERP (50% steady-state fee-only basis).
    step_checked(
        &mut s,
        1_000,
        vec![perp_accept(holder, PERP_PROD, 500 * MINE, 500 * MINE)],
    );
    step_checked(
        &mut s,
        1_000,
        vec![perp_settle(
            0,
            0,
            vec![FeeLeg {
                payee: None,
                amount: 500 * MINE,
            }],
        )],
    );
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].issued, 250 * MINE);
    // Roll 2 days so holder's PERP becomes eligible.
    step_checked(&mut s, DAY, vec![]);
    step_checked(&mut s, DAY, vec![]);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].supply, 250 * MINE);
    let distributed_before =
        s.biz_pools[&PERP_BUSINESS_ID].committed + s.biz_pools[&PERP_BUSINESS_ID].routed;

    // Trader win streak exhausts PERP backing and queues a FIFO claim (w2), while an already-open
    // obligation (loser) settles later to drive recovery once backing is at 0.
    let avail = s.biz_pools[&PERP_BUSINESS_ID].backing;
    step_checked(
        &mut s,
        3_600_000,
        vec![
            perp_accept(w1, PERP_PROD, 100 * MINE, avail),
            perp_accept(w2, PERP_PROD, 100 * MINE, 600 * MINE),
            perp_accept(loser, PERP_PROD, 2_500 * MINE, 0),
        ],
    );
    let w1_before = s.accounts[&w1].mine;
    let w2_before = s.accounts[&w2].mine;
    // Settle w1 with full profit == avail - 200 (leaves 200 backing), then w2 wins 600 (pays 200, queues 400).
    let w1_profit = avail - 200 * MINE;
    step_checked(
        &mut s,
        1_000,
        vec![
            perp_settle(1, 100 * MINE + w1_profit, vec![]),
            perp_settle(2, 700 * MINE, vec![]),
        ],
    );
    assert_eq!(s.accounts[&w1].mine, w1_before + 100 * MINE + w1_profit);
    assert_eq!(s.accounts[&w2].mine, w2_before + 300 * MINE); // 100 margin + 200 paid
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 400 * MINE);

    // Daily close distributes 0 to PERP holders while queue_debt > 0.
    step_checked(&mut s, DAY, vec![]);
    assert_eq!(
        s.biz_pools[&PERP_BUSINESS_ID].committed + s.biz_pools[&PERP_BUSINESS_ID].routed,
        distributed_before
    );

    // Recovery: loser's open obligation settles as a 2,500 MINE loss -> drains w2's 400 FIFO first,
    // rebuilds backing above tier2, and next daily close resumes distributing earnings to PERP holders!
    step_checked(&mut s, 1_000, vec![perp_settle(3, 0, vec![])]);
    assert_eq!(s.accounts[&w2].mine, w2_before + 700 * MINE);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 2_100 * MINE);

    step_checked(&mut s, DAY, vec![]);
    assert!(
        s.biz_pools[&PERP_BUSINESS_ID].committed + s.biz_pools[&PERP_BUSINESS_ID].routed
            > distributed_before,
        "PERP holder distributions must resume after queue clears and backing recovers"
    );

    // Zero contagion to EDGE house, NDF passive AMM, bystander, treasury, or any rule account.
    let iso1 = IsolationSnapshot::of(&s, bystander);
    assert_eq!(iso1.bystander, iso0.bystander);
    assert_eq!(iso1.treasury, iso0.treasury);
    assert_eq!(iso1.rule, iso0.rule);
    assert_eq!(iso1.house_cash, iso0.house_cash);
    assert_eq!(iso1.house_won, iso0.house_won);
    assert_eq!(iso1.house_paid, iso0.house_paid);
    assert_eq!(iso1.fwd_maker, iso0.fwd_maker);
    assert_eq!(iso1.fwd_bank, iso0.fwd_bank);
    assert_eq!(iso1.fwd_pot, iso0.fwd_pot);
    assert_eq!(iso1.rewards, iso0.rewards);
    assert_eq!(iso1.total, iso0.total);
}

#[derive(Clone, Debug)]
enum EdgeAction {
    BetAndSettle {
        player: u8,
        stake_mine: u64,
        profit_mine: u64,
        win_bps: u16,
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
enum PerpHouseAction {
    Obligation {
        trader: u8,
        margin_mine: u64,
        profit_mine: u64,
        win_bps: u16,
    },
    Fund {
        amount_mine: u64,
    },
    RollDay,
}

fn perp_house_action_strategy() -> impl Strategy<Value = PerpHouseAction> {
    prop_oneof![
        7 => (0u8..3, 1u64..20, 1u64..30, 0u16..20_000).prop_map(
            |(trader, margin_mine, profit_mine, win_bps)| PerpHouseAction::Obligation {
                trader,
                margin_mine,
                profit_mine,
                win_bps,
            }
        ),
        1 => (1u64..25).prop_map(|amount_mine| PerpHouseAction::Fund { amount_mine }),
        2 => Just(PerpHouseAction::RollDay),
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
                    let min_immediate = returned.min(stake);
                    prop_assert!(s.accounts[&who].mine >= bal_before + min_immediate);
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
                    let distributed_before = s.house.committed + s.house.routed;
                    step_checked(&mut s, DAY, vec![]);
                    if debt_before > 0 {
                        prop_assert_eq!(s.house.committed + s.house.routed, distributed_before);
                    }
                }
            }
            let iso = IsolationSnapshot::of(&s, bystander);
            prop_assert_eq!(iso.bystander, iso0.bystander);
            prop_assert_eq!(iso.treasury, iso0.treasury);
            prop_assert_eq!(iso.rule, iso0.rule);
            prop_assert_eq!(iso.perp_backing, iso0.perp_backing);
            prop_assert_eq!(iso.fwd_maker, iso0.fwd_maker);
            prop_assert_eq!(iso.fwd_bank, iso0.fwd_bank);
            prop_assert_eq!(iso.fwd_pot, iso0.fwd_pot);
            prop_assert_eq!(iso.rewards, iso0.rewards);
            prop_assert_eq!(iso.total, iso0.total);
            prop_assert!(s.house.queue_debt == 0 || s.house.cash == 0);
        }
    }

    #[test]
    fn proptest_perp_house_no_contagion_fifo_margin_first_conservation(
        actions in prop::collection::vec(perp_house_action_strategy(), 1..40)
    ) {
        let mut p = settled_params();
        p.spot_genesis_pool_mine = 0;
        p.perp_house_mine = 200 * MINE;
        p.all_mine = p.pool_mine
            + p.perp_house_mine
            + p.spot_liquidity_mine
            + p.grad_treasury_mine
            + p.mm_guard_mine
            + p.bots_genesis_mine
            + p.treasury_genesis_mine
            + p.mined_cap
            + p.loss_claim_mine
            + p.season1_points_mine
            + p.investors_mine
            + p.team_mine;

        let mut s = State::genesis(p).expect("genesis");
        {
            let pool = s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap();
            pool.manifest.risk_policy.obligation_bps = 10_000;
            pool.manifest.risk_policy.long_obligation_bps = 10_000;
            pool.manifest.risk_policy.window_bps = 10_000;
            pool.manifest.risk_policy.open_bps = 10_000;
            pool.manifest.risk_policy.min_capacity = 1;
        }
        step_checked(&mut s, 1_000, vec![perp_admit_product(PERP_PROD)]);

        let traders = [u(1), u(2), u(3)];
        let bystander = u(9);
        for acc in traders.into_iter().chain([bystander]) {
            fund_account(&mut s, acc, 5_000 * MINE);
        }
        let iso0 = IsolationSnapshot::of(&s, bystander);

        for action in actions {
            match action {
                PerpHouseAction::Obligation { trader, margin_mine, profit_mine, win_bps } => {
                    let who = traders[trader as usize];
                    let margin = Amount::from(margin_mine) * MINE;
                    let max_profit = Amount::from(profit_mine) * MINE;
                    let ob = s.biz_pools[&PERP_BUSINESS_ID].next_obligation;
                    let fx_open = step_checked(
                        &mut s,
                        1_000,
                        vec![perp_accept(who, PERP_PROD, margin, max_profit)],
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
                    let head_before = s.biz_pools[&PERP_BUSINESS_ID].queue_head;
                    let fx_settle = step_checked(&mut s, 1_000, vec![perp_settle(ob, returned, vec![])]);
                    let min_immediate = returned.min(margin);
                    prop_assert!(s.accounts[&who].mine >= bal_before + min_immediate);
                    prop_assert!(s.biz_pools[&PERP_BUSINESS_ID].queue_head >= head_before);
                    for e in &fx_settle {
                        if let Effect::PoolQueuePaid {
                            business, amount, ..
                        } = e
                        {
                            if *business == PERP_BUSINESS_ID {
                                prop_assert!(*amount > 0);
                            }
                        }
                    }
                }
                PerpHouseAction::Fund { amount_mine } => {
                    let who = traders[0];
                    step_with(&mut s, 1_000, |s| {
                        vec![tx_item(
                            s,
                            who,
                            TxBody::PoolFund {
                                business: PERP_BUSINESS_ID,
                                amount: Amount::from(amount_mine) * MINE,
                            },
                        )]
                    });
                }
                PerpHouseAction::RollDay => {
                    let debt_before = s.biz_pools[&PERP_BUSINESS_ID].queue_debt;
                    let distributed_before = s.biz_pools[&PERP_BUSINESS_ID].committed
                        + s.biz_pools[&PERP_BUSINESS_ID].routed;
                    step_checked(&mut s, DAY, vec![]);
                    if debt_before > 0 {
                        prop_assert_eq!(
                            s.biz_pools[&PERP_BUSINESS_ID].committed
                                + s.biz_pools[&PERP_BUSINESS_ID].routed,
                            distributed_before
                        );
                    }
                }
            }
            let iso = IsolationSnapshot::of(&s, bystander);
            prop_assert_eq!(iso.bystander, iso0.bystander);
            prop_assert_eq!(iso.treasury, iso0.treasury);
            prop_assert_eq!(iso.rule, iso0.rule);
            prop_assert_eq!(iso.house_cash, iso0.house_cash);
            prop_assert_eq!(iso.house_won, iso0.house_won);
            prop_assert_eq!(iso.house_paid, iso0.house_paid);
            prop_assert_eq!(iso.fwd_maker, iso0.fwd_maker);
            prop_assert_eq!(iso.fwd_bank, iso0.fwd_bank);
            prop_assert_eq!(iso.fwd_pot, iso0.fwd_pot);
            prop_assert_eq!(iso.rewards, iso0.rewards);
            prop_assert_eq!(iso.total, iso0.total);
            let perp = &s.biz_pools[&PERP_BUSINESS_ID];
            prop_assert!(perp.queue_debt == 0 || perp.backing == 0);
        }
    }
}

#[test]
fn aud02_perp_and_art_business_ids_are_distinct_and_bankruptcy_remote() {
    use mine_kernel::art::{art_pool_manifest, ART_BUSINESS_ID};
    use mine_kernel::biz::GatesEvidence;
    use mine_kernel::types::business_ids;
    use mine_kernel::BusinessId;

    assert_eq!(PERP_BUSINESS_ID, business_ids::PERP);
    assert_eq!(PERP_BUSINESS_ID, BusinessId(1));
    assert_eq!(ART_BUSINESS_ID, business_ids::ART);
    assert_eq!(ART_BUSINESS_ID, BusinessId(4));
    assert_ne!(PERP_BUSINESS_ID, ART_BUSINESS_ID);

    let mut p = settled_params();
    p.drop_graduation_enabled = false;
    p.grad_treasury_mine -= 1_000 * MINE;
    p.perp_house_mine = 1_000 * MINE;
    p.investors_mine += p.spot_genesis_total_mine();
    p.spot_genesis_pool_mine = 0;
    let mut s = State::genesis(p).expect("genesis");
    fund_account(&mut s, u(1), 50_000 * MINE);
    fund_account(&mut s, u(2), 50_000 * MINE);
    fund_account(&mut s, u(9), 50_000 * MINE);
    // Widen PERP risk caps in test so two wins exhaust PERP's 1,000 MINE vault into FIFO queue.
    {
        let pool = s.biz_pools.get_mut(&PERP_BUSINESS_ID).unwrap();
        pool.manifest.risk_policy.obligation_bps = 20_000;
        pool.manifest.risk_policy.long_obligation_bps = 20_000;
        pool.manifest.risk_policy.window_bps = 30_000;
        pool.manifest.risk_policy.open_bps = 30_000;
        pool.manifest.risk_policy.min_capacity = 1;
    }
    // Both genesis PERP house (BusinessId(1)) and admitted ART pool (BusinessId(4)) coexist.
    assert!(s.biz_pools.contains_key(&PERP_BUSINESS_ID));
    let art_manifest = art_pool_manifest(u(9));
    step_checked(
        &mut s,
        1_000,
        vec![
            Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Propose {
                    manifest: art_manifest,
                }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Qualify {
                    gates: GatesEvidence {
                        solvency: [1; 32],
                        product_risk: [2; 32],
                        authority: [3; 32],
                    },
                }),
            }),
            Item::Chain(ChainInput::PoolAdmin {
                business: ART_BUSINESS_ID,
                call: Box::new(PoolAdmin::Activate),
            }),
        ],
    );
    assert!(s.biz_pools.contains_key(&PERP_BUSINESS_ID));
    assert!(s.biz_pools.contains_key(&ART_BUSINESS_ID));

    // Fund ART pool directly (from its authorized funder u(9)) and verify PERP obligations &
    // insolvency queue leave ART untouched.
    let fx_fund_art = step_with(&mut s, 1_000, |st| {
        vec![tx_item(
            st,
            u(9),
            TxBody::PoolFund {
                business: ART_BUSINESS_ID,
                amount: 10_000 * MINE,
            },
        )]
    });
    assert!(!fx_fund_art
        .iter()
        .any(|e| matches!(e, Effect::Refused { .. })));
    let art_before = s.biz_pools[&ART_BUSINESS_ID].clone();
    assert_eq!(art_before.backing, 10_000 * MINE);

    // Admit a product on PERP, open two obligations, and settle into PERP FIFO insolvency queue.
    let fx_admit = step_checked(&mut s, 1_000, vec![perp_admit_product(PERP_PROD)]);
    assert!(!fx_admit.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let fx_open = step_checked(
        &mut s,
        1_000,
        vec![
            perp_accept(u(1), PERP_PROD, 100 * MINE, 1_000 * MINE),
            perp_accept(u(2), PERP_PROD, 100 * MINE, 800 * MINE),
        ],
    );
    assert!(!fx_open.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let fx_settle = step_checked(
        &mut s,
        1_000,
        vec![
            perp_settle(0, 1_100 * MINE, vec![]),
            perp_settle(1, 800 * MINE, vec![]),
        ],
    );
    assert!(!fx_settle
        .iter()
        .any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].queue_debt, 700 * MINE);

    // ART pool is completely unaffected by PERP insolvency.
    assert_eq!(s.biz_pools[&ART_BUSINESS_ID], art_before);
    assert_eq!(s.biz_pools[&ART_BUSINESS_ID].backing, 10_000 * MINE);
    assert_eq!(s.biz_pools[&ART_BUSINESS_ID].queue_debt, 0);
}

#[test]
fn launch_forward_limits_new_gross_payout_to_twice_margin() {
    let mut p = settled_params();
    p.forward.cap_gross_payout_at_twice_margin = true;
    let mut s = State::genesis(p).expect("genesis");
    let alice = u(1);
    let bob = u(2);
    fund_account(&mut s, alice, 100_000 * MINE);
    fund_account(&mut s, bob, 100_000 * MINE);

    let open = |s: &State, who, side, mine| {
        tx_item(
            s,
            who,
            TxBody::FwdOpen {
                side,
                mine,
                least: 0,
            },
        )
    };
    let fx = step_with(&mut s, 1_000, |s| {
        vec![open(s, alice, Side::Buy, 50_000 * MINE)]
    });
    assert!(fx.iter().any(
        |effect| matches!(effect, Effect::FwdTraded { account: Some(who), .. } if *who == alice)
    ));

    let before = s.clone();
    let fx = step_with(&mut s, 2_000, |s| vec![open(s, bob, Side::Sell, MINE)]);
    assert!(fx.iter().any(|effect| matches!(
        effect,
        Effect::Refused {
            why: Refusal::FwdLimit,
            ..
        }
    )));
    assert_eq!(s.forward.pot, before.forward.pot);
    assert_eq!(s.accounts[&bob].mine, before.accounts[&bob].mine);

    let fx = step_with(&mut s, 3_000, |s| vec![open(s, alice, Side::Sell, MINE)]);
    assert!(fx.iter().any(
        |effect| matches!(effect, Effect::FwdTraded { account: Some(who), .. } if *who == alice)
    ));
    assert!(s.positions[&alice].buy < before.positions[&alice].buy);
    check_state(&s).expect("invariants after partial hedge");
}
