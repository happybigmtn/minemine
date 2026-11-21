//! Kernel-level verification for the 10-minute (and 20-minute) mining epoch proposal
//! (`docs/build/MINE-EPOCH-STUDY.md`).
//!
//! Branch-only prototype tests (D-224): proves emission conservation, EDGE casino A2
//! 1-hour invariance, newcomer FirstCheck + epoch-0 finality unlock, claim-and-run debt
//! saturation, general-lane allowance parity, and transition-epoch cap accounting.

mod common;

use common::{u, GENESIS_MS, HOUR, MINUTE};
use mine_kernel::house;
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, Amount, BlockInputs, Effect, FirstCheck, GameId, HourCheck, Item, MinuteShares, Params,
    Refusal, State, Tx, TxBody, MINE,
};

fn block(s: &State, time_ms: u64, items: Vec<Item>) -> (State, Vec<Effect>) {
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [7u8; 32],
        beacon: None,
        items,
    };
    apply(s, &inputs)
}

#[test]
fn ten_and_twenty_min_profiles_preserve_exact_emission_and_time_bounds() {
    let p60 = Params::settled(keys(), GENESIS_MS);
    let p20 = Params::settled_20min(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);

    for p in [&p60, &p20, &p10] {
        assert_eq!(p.check(), Ok(()));
        // Exact 24-hour day, 250 MINE/min pool, 5,000-hour era, 150M mined_cap.
        assert_eq!(p.epoch_ms * p.day_epochs, 86_400_000);
        assert_eq!(p.epoch_ms / p.minutes as u64, 60_000);
        assert_eq!(p.minute_pool(0), 250 * MINE);
        assert_eq!(p.halving_epochs * p.epoch_ms, 5_000 * HOUR);
        assert_eq!(2 * p.epoch_pool * p.halving_epochs as Amount, p.mined_cap);
        assert_eq!(p.mined_cap, 150_000_000 * MINE);
        // 30-day fleet stop, 4-year backstop, 1-hour EDGE casino A2 window.
        assert_eq!(p.fleet_stop_epochs as u64 * p.epoch_ms, 30 * 86_400_000);
        assert_eq!(p.backstop_epoch * p.epoch_ms, 4 * 365 * 86_400_000);
        assert_eq!(p.house.hour_ms, HOUR);
    }

    // Exact halving parity at identical wall-clock timestamps across eras 0..5.
    for era in 0..6u64 {
        let t = GENESIS_MS + era * 5_000 * HOUR + 123 * MINUTE;
        assert_eq!(
            p10.minute_pool(p10.epoch_at(t)),
            p60.minute_pool(p60.epoch_at(t))
        );
        assert_eq!(
            p20.minute_pool(p20.epoch_at(t)),
            p60.minute_pool(p60.epoch_at(t))
        );
    }
}

#[test]
fn edge_casino_a2_stays_one_wall_clock_hour_under_ten_min_epochs() {
    let p = Params::settled_10min(keys(), GENESIS_MS);
    let mut s = State::genesis(p.clone()).expect("10-min genesis builds");
    s.opened.tables_day = 1;

    let alice = u(1);

    // Directly test `house::hour_at` and A2 exposure across 10-min epoch boundaries.
    // Mine epoch 0 solo for Alice (2,500 MINE) and finalize at t = 20 min (still wall-clock hour 0!).
    let t_fin = GENESIS_MS + 20 * MINUTE; // epoch 2, hour 0
    let (s_funded, fx_fund) = block(
        &s,
        t_fin,
        vec![Item::Mining(mine_kernel::MiningClose {
            epoch: 0,
            shares: vec![mine_kernel::MinerShare {
                account: alice,
                minutes: (1u64 << 10) - 1,
            }],
        })],
    );
    assert!(
        !fx_fund.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "funding epoch 0 failed: {fx_fund:?}"
    );
    s = s_funded;
    assert_eq!(s.accounts[&alice].mine, 2_500 * MINE);

    let t0 = GENESIS_MS + 25 * MINUTE; // epoch 2, hour 0
    let t1 = GENESIS_MS + 35 * MINUTE; // epoch 3 (10-min crossed!), still hour 0
    let t2 = GENESIS_MS + 55 * MINUTE; // epoch 5, still hour 0
    let t3 = GENESIS_MS + 65 * MINUTE; // epoch 6, hour 1 (wall-clock hour crossed)

    assert_eq!(s.params.epoch_at(t0), 2);
    assert_eq!(s.params.epoch_at(t1), 3);
    assert_eq!(s.params.epoch_at(t2), 5);
    assert_eq!(s.params.epoch_at(t3), 6);

    assert_eq!(house::hour_at(GENESIS_MS, s.params.house.hour_ms, t0), 0);
    assert_eq!(house::hour_at(GENESIS_MS, s.params.house.hour_ms, t1), 0);
    assert_eq!(house::hour_at(GENESIS_MS, s.params.house.hour_ms, t2), 0);
    assert_eq!(house::hour_at(GENESIS_MS, s.params.house.hour_ms, t3), 1);

    // Admit a book in epoch 2 (still hour 0), then verify A2 headroom does NOT reset in epoch 3
    // (t = 35 min) and DOES reset in hour 1 (t = 65 min).
    let game = GameId(100);
    // k_min = 1,750,000 MINE => A1 = 2% (35,000), A2 = 10% (175,000).
    let (s1, fx1) = block(
        &s,
        t0,
        vec![Item::Tx(Tx {
            signer: alice,
            nonce: 0,
            body: TxBody::HouseBet {
                round: 1,
                game,
                stake: 1_000 * MINE,
                most_stake: 1_000 * MINE,
                max_profit: 35_000 * MINE,
                cost: 50 * MINE,
                cost_frac: 0,
                long: false,
                shared: None,
                returns: Vec::new(),
                feed: 0,
                hand: None,
            },
        })],
    );
    assert!(
        !fx1.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "book 1 admitted: {fx1:?}"
    );
    // Advance across epoch 2 -> epoch 3 (t = 35 min): A2 MUST still show 35,000 used.
    let (s2, _) = block(&s1, t1, vec![]);
    assert_eq!(s2.epoch, 3);
    assert_eq!(s2.house.hour, 0);
    assert_eq!(s2.house.hour_profit, 35_000 * MINE);
    // Without decoupling, house::admission at t=35m would think hour=3 and treat hour_profit as 0.
    // With decoupling, A2 headroom reflects the 35,000 already consumed in hour 0.
    let cap_a2 = mine_kernel::num::part(house::capacity(&s2), s2.params.house.casino_hour_bps);
    // Test casino-wide A2 on a second game (GameId(101), which has 0 open exposure so A3 does not bind):
    // pushing past cap_a2 in epoch 3 (still wall-clock hour 0) MUST be refused by A2 (rule 2).
    let game2 = GameId(101);
    assert_eq!(
        house::admission(&s2, game2, 1_000 * MINE, cap_a2 - 34_000 * MINE, false),
        Some(2)
    );
    // At t = 65 min (wall-clock hour 1), the same added exposure is admitted because the hour rolled.
    let (s3, _) = block(&s2, t3, vec![]);
    assert_eq!(
        house::admission(&s3, game2, 1_000 * MINE, cap_a2 - 34_000 * MINE, false),
        None
    );
}

#[test]
fn newcomer_unlocks_full_epoch_spendability_in_20_min_under_10min_epochs() {
    let p = Params::settled_10min(keys(), GENESIS_MS);
    let mut s = State::genesis(p).expect("10-min genesis builds");
    let alice = u(1);
    let bob = u(2);

    // Minute 0 closes at t = 1m05s -> Alice (newcomer) waits; FirstCheck lands it immediately.
    let (next, _) = block(
        &s,
        GENESIS_MS + MINUTE + 5_000,
        vec![Item::Minute(MinuteShares {
            epoch: 0,
            minute: 0,
            accounts: vec![alice, bob],
        })],
    );
    s = next;
    let (next, _) = block(
        &s,
        GENESIS_MS + MINUTE + 6_000,
        vec![Item::FirstCheck(FirstCheck { account: alice })],
    );
    s = next;
    let share_1 = 125 * MINE; // 250 / 2
    assert_eq!(s.accounts[&alice].mine, share_1);
    assert_eq!(s.accounts[&alice].checked, share_1);

    // Minutes 1..9 of epoch 0 close: all land as fresh MINE, but spendable is capped at 1*share_1.
    for m in 1..10u8 {
        let t = GENESIS_MS + (m as u64 + 1) * MINUTE + 5_000;
        let (next, _) = block(
            &s,
            t,
            vec![Item::Minute(MinuteShares {
                epoch: 0,
                minute: m,
                accounts: vec![alice, bob],
            })],
        );
        s = next;
    }
    assert_eq!(s.accounts[&alice].mine, 10 * share_1);
    assert_eq!(s.accounts[&alice].fresh, 10 * share_1);
    assert_eq!(s.accounts[&alice].checked, share_1);

    // Trying to transfer 500 MINE (4 shares) before epoch 0 finalizes is refused (decision 75).
    let (next, fx) = block(
        &s,
        GENESIS_MS + 11 * MINUTE,
        vec![Item::Tx(Tx {
            signer: alice,
            nonce: 0,
            body: TxBody::Transfer {
                to: u(3),
                asset: mine_kernel::Asset::Mine,
                amount: 4 * share_1,
                tag: 0,
            },
        })],
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Insufficient,
            ..
        }
    )));
    s = next;

    // At t = 20 min (epoch 2 = 0 + credit_after_epochs), epoch 0 finalizes!
    let (next, fx) = block(
        &s,
        GENESIS_MS + 20 * MINUTE,
        vec![Item::Check(HourCheck {
            epoch: 0,
            passed: vec![alice, bob],
        })],
    );
    s = next;
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Mined {
            epoch: 0,
            miners,
            ..
        } if *miners == 2_500 * MINE
    )));
    assert_eq!(s.accounts[&alice].fresh, 0);
    assert_eq!(s.accounts[&alice].checked, 10 * share_1);

    // Now Alice can spend all 1,250 MINE at t = 20 min (vs 180 min on hourly!).
    let next_nonce = s.accounts[&alice].nonce;
    let (next, fx) = block(
        &s,
        GENESIS_MS + 20 * MINUTE + 1_000,
        vec![Item::Tx(Tx {
            signer: alice,
            nonce: next_nonce,
            body: TxBody::Transfer {
                to: u(3),
                asset: mine_kernel::Asset::Mine,
                amount: 10 * share_1,
                tag: 0,
            },
        })],
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "unexpected refusal: {fx:?}"
    );
    assert_eq!(next.accounts[&u(3)].mine, 10 * share_1);
}

#[test]
fn claim_and_run_debt_saturates_after_10_cycles_at_10min_vs_60_at_hourly() {
    let p = Params::settled_10min(keys(), GENESIS_MS);
    let mut s = State::genesis(p).expect("10-min genesis builds");
    let cheater = u(1);
    let sink = u(2);

    // 1 honest minute + FirstCheck => checked = 250 MINE (solo miner for clean arithmetic).
    let (next, _) = block(
        &s,
        GENESIS_MS + MINUTE + 5_000,
        vec![Item::Minute(MinuteShares {
            epoch: 0,
            minute: 0,
            accounts: vec![cheater],
        })],
    );
    s = next;
    let (next, _) = block(
        &s,
        GENESIS_MS + MINUTE + 6_000,
        vec![Item::FirstCheck(FirstCheck { account: cheater })],
    );
    s = next;
    let s_unit = 250 * MINE;
    // Let epoch 0 void (cheater transfers 250 MINE to sink, fails check -> debt = 250 MINE).
    let (next, _) = block(
        &s,
        GENESIS_MS + 2 * MINUTE,
        vec![Item::Tx(Tx {
            signer: cheater,
            nonce: 0,
            body: TxBody::Transfer {
                to: sink,
                asset: mine_kernel::Asset::Mine,
                amount: s_unit,
                tag: 0,
            },
        })],
    );
    s = next;
    let (next, _) = block(
        &s,
        GENESIS_MS + 20 * MINUTE,
        vec![Item::Check(HourCheck {
            epoch: 0,
            passed: vec![],
        })],
    );
    s = next;
    assert_eq!(s.accounts[&cheater].debt, s_unit);
    assert_eq!(s.accounts[&cheater].checked, s_unit);

    // Repeat single-epoch claim-and-run cycles: each cycle claims all 10 minutes of epoch `e`,
    // pays existing debt from the first `d` minutes, lands the rest, transfers `s_unit` to sink,
    // and voids at `e + 2`. After 10 total steals (debt = 10 * s_unit = 2,500 MINE), a 10-min
    // epoch can no longer land a single fresh share.
    let mut nonce = 1u64;
    let mut cycles_stolen = 1u64; // epoch 0 already stole 1*s_unit
    let mut epoch = 2u64;
    while s.accounts[&cheater].debt < 10 * s_unit {
        for m in 0..10u8 {
            let t = GENESIS_MS + epoch * 10 * MINUTE + (m as u64 + 1) * MINUTE + 5_000;
            let (next, _) = block(
                &s,
                t,
                vec![Item::Minute(MinuteShares {
                    epoch,
                    minute: m,
                    accounts: vec![cheater],
                })],
            );
            s = next;
        }
        assert!(s.accounts[&cheater].mine >= s_unit);
        let (next, fx) = block(
            &s,
            GENESIS_MS + (epoch + 1) * 10 * MINUTE + 10_000,
            vec![Item::Tx(Tx {
                signer: cheater,
                nonce,
                body: TxBody::Transfer {
                    to: sink,
                    asset: mine_kernel::Asset::Mine,
                    amount: s_unit,
                    tag: 0,
                },
            })],
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
        nonce += 1;
        cycles_stolen += 1;
        s = next;

        // Void epoch `epoch` at `epoch + 2`.
        let (next, _) = block(
            &s,
            GENESIS_MS + (epoch + 2) * 10 * MINUTE,
            vec![Item::Check(HourCheck {
                epoch,
                passed: vec![],
            })],
        );
        s = next;
        epoch += 2;
    }

    assert_eq!(cycles_stolen, 10);
    assert_eq!(s.accounts[&cheater].debt, 10 * s_unit);
    assert_eq!(s.accounts[&sink].mine, 10 * s_unit);

    // Next 10-min epoch: all 10 claimed minutes are withheld against debt; 0 MINE lands!
    for m in 0..10u8 {
        let t = GENESIS_MS + epoch * 10 * MINUTE + (m as u64 + 1) * MINUTE + 5_000;
        let (next, _) = block(
            &s,
            t,
            vec![Item::Minute(MinuteShares {
                epoch,
                minute: m,
                accounts: vec![cheater],
            })],
        );
        s = next;
    }
    assert_eq!(s.accounts[&cheater].mine, 0);
}

#[test]
fn general_allowance_preserves_hourly_rate_and_stake_cap_threshold() {
    let p60 = Params::settled(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);
    let mut s60 = State::genesis(p60).unwrap();
    let mut s10 = State::genesis(p10).unwrap();

    // Base allowance: 60/hr vs 10/10min (60/hr).
    assert_eq!(s60.allowance_of(&u(1)), 60);
    assert_eq!(s10.allowance_of(&u(1)) * 6, 60);

    // At 5,400 MINE staked: max allowance 600/hr vs 100/10min (600/hr).
    for s in [&mut s60, &mut s10] {
        s.accounts.insert(
            u(1),
            mine_kernel::Account {
                mine: 5_400 * MINE,
                checked: 5_400 * MINE,
                ..Default::default()
            },
        );
    }
    assert_eq!(s60.allowance_of(&u(1)), 600);
    assert_eq!(s10.allowance_of(&u(1)) * 6, 600);
}

#[test]
fn live_migration_transition_epoch_preserves_day_era_and_cap_continuity() {
    let p60 = Params::settled(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);
    // Suppose a live hourly chain cuts over at UTC day boundary H_cut = 719 (end of day 29, 30 days in).
    let h_cut = 30 * 24 - 1; // 719
    let t_cut = GENESIS_MS + (h_cut + 1) * HOUR;
    let e0_v2 = (h_cut + 1) * 6; // 4,320

    assert_eq!(p10.epoch_at(t_cut), e0_v2);
    assert_eq!(p60.day_of(h_cut + 1), p10.day_of(e0_v2));
    assert_eq!(p60.era_of(h_cut + 1), p10.era_of(e0_v2));
    assert_eq!(p60.minute_pool(h_cut + 1), p10.minute_pool(e0_v2));
    // Exact remaining cap conservation: minted in V1 (epochs 0..=h_cut) + max remaining in V2 (e0_v2..inf) == mined_cap.
    let v1_max = (h_cut + 1) as Amount * p60.epoch_pool;
    let v2_era0_rem = (p10.halving_epochs - e0_v2) as Amount * p10.epoch_pool;
    let v2_later_eras = p10.epoch_pool * p10.halving_epochs as Amount; // sum_{k>=1} 2^-k * era0 = era0
    assert_eq!(v1_max + v2_era0_rem + v2_later_eras, p60.mined_cap);
}
