//! Kernel-level verification for the 20-minute default mining epoch rollout (D-303) and the
//! ready 10-minute profile (`docs/build/MINE-EPOCH-STUDY.md`):
//! proves emission & 150M cap conservation, EDGE casino A2 1-hour invariance, newcomer
//! FirstCheck + epoch-0 finality unlock, daily `fleet_stop_days` retirement under diurnal
//! swings, void-demotion debt-recycling hardening (`short > 0`), general-lane allowance parity,
//! and transition-epoch cap accounting.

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
fn twenty_min_default_and_ten_min_profiles_preserve_exact_emission_and_time_bounds() {
    let p60 = Params::settled_hourly(keys(), GENESIS_MS);
    let p20 = Params::settled(keys(), GENESIS_MS);
    let p20_explicit = Params::settled_20min(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);

    // Active default `Params::settled()` IS the 20-minute V2 profile (D-303 + D-469).
    assert_eq!(p20, p20_explicit);
    assert_eq!(p20.epoch_ms, 1_200_000);
    assert_eq!(p20.minutes, 20);
    assert_eq!(p20.day_epochs, 72);
    assert_eq!(p20.epoch_pool, 1_250 * MINE);
    assert_eq!(p20.halving_epochs, 60_000);
    assert_eq!(p20.credit_after_epochs, 2);

    for p in [&p60, &p20, &p10] {
        assert_eq!(p.check(), Ok(()));
        // Exact 24-hour day, 62.5 MINE/min V2 pool, 20,000-hour (833.3-day) era, 150M mined_cap.
        assert_eq!(p.epoch_ms * p.day_epochs, 86_400_000);
        assert_eq!(p.epoch_ms / p.minutes as u64, 60_000);
        assert_eq!(p.minute_pool(0), 125 * MINE / 2);
        assert_eq!(p.halving_epochs * p.epoch_ms, 20_000 * HOUR);
        assert_eq!(2 * p.epoch_pool * p.halving_epochs as Amount, p.mined_cap);
        assert_eq!(p.mined_cap, 150_000_000 * MINE);
        // 30-day daily fleet stop, 4-year backstop, 1-hour EDGE casino A2 window.
        assert_eq!(p.fleet_stop_days, 30);
        assert_eq!(p.backstop_epoch * p.epoch_ms, 4 * 365 * 86_400_000);
        assert_eq!(p.house.hour_ms, HOUR);
    }

    // Exact halving parity at identical wall-clock timestamps across eras 0..5.
    for era in 0..6u64 {
        let t = GENESIS_MS + era * 20_000 * HOUR + 123 * MINUTE;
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
    let mut p = Params::settled_10min(keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.house.k_min = 1_750_000 * MINE;
    p.house.table_open_bps = 1_000;
    let mut s = State::genesis(p.clone()).expect("10-min genesis builds");
    s.opened.tables_day = 1;

    let alice = u(1);

    // Directly test `house::hour_at` and A2 exposure across 10-min epoch boundaries.
    // Mine epoch 0 solo for Alice (625 MINE) and finalize at t = 20 min (still wall-clock hour 0!).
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
    assert_eq!(s.accounts[&alice].mine, 625 * MINE);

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
                stake: 500 * MINE,
                most_stake: 500 * MINE,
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
    let mut p = Params::settled_10min(keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.house.k_min = 1_750_000 * MINE;
    p.house.table_open_bps = 1_000;
    let share_1 = p.minute_pool(0) / 2; // 31.25 MINE under MINE V2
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

    // Trying to transfer 4 shares before epoch 0 finalizes is refused (decision 75).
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
        } if *miners == 20 * share_1
    )));
    assert_eq!(s.accounts[&alice].fresh, 0);
    assert_eq!(s.accounts[&alice].checked, 10 * share_1);

    // Now Alice can spend all 10 shares at t = 20 min (vs 180 min on hourly!).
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
fn void_with_short_demotes_account_and_caps_claim_and_run_to_one_share() {
    for mut p in [
        Params::settled(keys(), GENESIS_MS),
        Params::settled_10min(keys(), GENESIS_MS),
    ] {
        p.full_crowd = 0;
    p.mining_daily_cap = 0;
        p.mining_daily_cap = 0;
        let epoch_ms = p.epoch_ms;
        let minutes = p.minutes;
        let s_unit = p.minute_pool(0);
        let mut s = State::genesis(p).expect("genesis builds");
        let cheater = u(1);
        let sink = u(2);

        // 1 honest minute + FirstCheck => checked = s_unit (solo miner for clean arithmetic).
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

        // Transfer s_unit to sink and let epoch 0 void -> short = s_unit > 0!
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
            GENESIS_MS + 2 * epoch_ms,
            vec![Item::Check(HourCheck {
                epoch: 0,
                passed: vec![],
            })],
        );
        s = next;
        assert_eq!(s.accounts[&cheater].debt, s_unit);
        // Demoted back to waiting mode on void with short > 0!
        assert_eq!(s.accounts[&cheater].checked, 0);
        assert_eq!(s.accounts[&sink].mine, s_unit);
        mine_kernel::invariants::check_state(&s).expect("invariants hold after void-demotion");

        // Next epoch: cheater claims minutes, tries FirstCheck (REFUSED!), and gets 0 provisional MINE.
        let epoch = 2u64;
        for m in 0..minutes as u8 {
            let t = GENESIS_MS + epoch * epoch_ms + (m as u64 + 1) * MINUTE + 5_000;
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
            if m == 0 {
                let (after_fc, fx_fc) = block(
                    &s,
                    t + 1_000,
                    vec![Item::FirstCheck(FirstCheck { account: cheater })],
                );
                assert!(fx_fc.iter().any(|e| matches!(
                    e,
                    Effect::Refused {
                        why: Refusal::BadFirstCheck,
                        ..
                    }
                )));
                s = after_fc;
            }
        }
        // Zero MINE landed provisionally; all minutes sit in waiting until a full check passes.
        assert_eq!(s.accounts[&cheater].mine, 0);
        assert_eq!(s.accounts[&cheater].fresh, 0);
        assert_eq!(
            s.shares[&(epoch, cheater)].waiting,
            minutes as u128 * s_unit
        );
        mine_kernel::invariants::check_state(&s).expect("invariants hold while demoted");

        // Passing a full epoch check pays the 1s debt first, credits the rest, and restores checked.
        let (next, _) = block(
            &s,
            GENESIS_MS + (epoch + 2) * epoch_ms,
            vec![Item::Check(HourCheck {
                epoch,
                passed: vec![cheater],
            })],
        );
        s = next;
        assert_eq!(s.accounts[&cheater].debt, 0);
        assert_eq!(s.supply.owed, 0);
        assert_eq!(s.accounts[&cheater].mine, (minutes as u128 - 1) * s_unit);
        assert_eq!(s.accounts[&cheater].checked, minutes as u128 * s_unit);
        mine_kernel::invariants::check_state(&s).expect("invariants hold after recovery");
    }
}

#[test]
fn honest_void_without_shortfall_preserves_checked_allowance() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.house.k_min = 1_750_000 * MINE;
    p.house.table_open_bps = 1_000;
    let epoch_ms = p.epoch_ms;
    let unit = p.minute_pool(0);
    let mut s = State::genesis(p).expect("20-min genesis builds");
    let alice = u(1);

    // Alice passes epoch 0 honestly (checked = minute_pool(0)).
    let (next, _) = block(
        &s,
        GENESIS_MS + 2 * epoch_ms,
        vec![Item::Mining(mine_kernel::MiningClose {
            epoch: 0,
            shares: vec![mine_kernel::MinerShare {
                account: alice,
                minutes: 1,
            }],
        })],
    );
    s = next;
    assert_eq!(s.accounts[&alice].checked, unit);

    // Epoch 2: Alice mines 1 minute, does NOT spend it, then her phone dies (void with short == 0).
    let (next, _) = block(
        &s,
        GENESIS_MS + 2 * epoch_ms + MINUTE + 5_000,
        vec![Item::Minute(MinuteShares {
            epoch: 2,
            minute: 0,
            accounts: vec![alice],
        })],
    );
    s = next;
    let (next, _) = block(
        &s,
        GENESIS_MS + 4 * epoch_ms,
        vec![Item::Check(HourCheck {
            epoch: 2,
            passed: vec![],
        })],
    );
    s = next;
    // Honest void (short == 0) leaves debt == 0 and preserves checked untouched!
    assert_eq!(s.accounts[&alice].debt, 0);
    assert_eq!(s.accounts[&alice].checked, unit);
    mine_kernel::invariants::check_state(&s).expect("invariants hold");
}

#[test]
fn fleet_stop_days_triggers_on_daily_aggregate_even_with_diurnal_epoch_spikes() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.fleet_stop_days = 2;
    let epoch_ms = p.epoch_ms;
    let day_epochs = p.day_epochs;
    let fleet0 = p.keys.fleet[0];
    let miner = u(1);
    let mut s = State::genesis(p).expect("20-min genesis builds");

    // Simulate 2 consecutive days where epoch 0 of each day has a diurnal spike where the fleet
    // holds 100% of shares (well above 5%!) while later epochs of the same day bring the daily
    // aggregate below 5% (1 fleet share out of 21 total = 4.76%).
    // Under the old per-epoch counter, that single diurnal spike would reset the streak to 0!
    // Under daily aggregation (`fleet_stop_days`), the daily total < 5% triggers cleanly.
    for day in 0..2u64 {
        let base_ep = day * day_epochs;
        // Epoch `base_ep`: fleet mines 1 minute alone (100% of that epoch!).
        let (next, _) = block(
            &s,
            GENESIS_MS + (base_ep + 2) * epoch_ms,
            vec![Item::Mining(mine_kernel::MiningClose {
                epoch: base_ep,
                shares: vec![mine_kernel::MinerShare {
                    account: fleet0,
                    minutes: 1,
                }],
            })],
        );
        s = next;
        // Epoch `base_ep + 1`: outside miner mines all 20 minutes -> daily total = 1 / 21 = 4.76% < 5%.
        let (next, _) = block(
            &s,
            GENESIS_MS + (base_ep + 3) * epoch_ms,
            vec![Item::Mining(mine_kernel::MiningClose {
                epoch: base_ep + 1,
                shares: vec![mine_kernel::MinerShare {
                    account: miner,
                    minutes: (1u64 << 20) - 1,
                }],
            })],
        );
        s = next;
        // Roll into next day: day::roll evaluates the daily aggregate!
        let (next, fx) = block(&s, GENESIS_MS + (day + 1) * day_epochs * epoch_ms, vec![]);
        s = next;
        if day == 0 {
            assert_eq!(s.mining.fleet_low_days, 1);
            assert!(!s.mining.fleet_stopped);
        } else {
            assert_eq!(s.mining.fleet_low_days, 2);
            assert!(s.mining.fleet_stopped);
            assert!(fx.contains(&Effect::FleetStopped));
        }
    }
}

#[test]
fn edge_casino_a2_stays_one_wall_clock_hour_under_twenty_min_default() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.house.k_min = 1_750_000 * MINE;
    p.house.table_open_bps = 1_000;
    let mut s = State::genesis(p).expect("20-min genesis builds");
    s.opened.tables_day = 1;
    let alice = u(1);

    // Fund Alice via epoch 0 (1,250 MINE), finalized at t = 40 min (epoch 2, still hour 0).
    let (next, fx) = block(
        &s,
        GENESIS_MS + 40 * MINUTE,
        vec![Item::Mining(mine_kernel::MiningClose {
            epoch: 0,
            shares: vec![mine_kernel::MinerShare {
                account: alice,
                minutes: (1u64 << 20) - 1,
            }],
        })],
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::Refused { .. })));
    s = next;
    assert_eq!(s.accounts[&alice].mine, 1_250 * MINE);

    // Admit a book at t = 45 min (epoch 2, hour 0).
    let (s1, fx1) = block(
        &s,
        GENESIS_MS + 45 * MINUTE,
        vec![Item::Tx(Tx {
            signer: alice,
            nonce: 0,
            body: TxBody::HouseBet {
                round: 1,
                game: GameId(100),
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
    assert!(!fx1.iter().any(|e| matches!(e, Effect::Refused { .. })));

    // At t = 55 min (epoch 2, hour 0), A2 still holds 35,000 used; at t = 65 min (epoch 3, hour 1), it resets.
    let cap_a2 = mine_kernel::num::part(house::capacity(&s1), s1.params.house.casino_hour_bps);
    assert_eq!(
        house::admission(
            &s1,
            GameId(101),
            1_000 * MINE,
            cap_a2 - 34_000 * MINE,
            false
        ),
        Some(2)
    );
    let (s2, _) = block(&s1, GENESIS_MS + 65 * MINUTE, vec![]);
    assert_eq!(s2.epoch, 3);
    assert_eq!(
        house::admission(
            &s2,
            GameId(101),
            1_000 * MINE,
            cap_a2 - 34_000 * MINE,
            false
        ),
        None
    );
}

#[test]
fn general_allowance_preserves_hourly_rate_and_stake_cap_threshold() {
    let p60 = Params::settled_hourly(keys(), GENESIS_MS);
    let p20 = Params::settled(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);
    let mut s60 = State::genesis(p60).unwrap();
    let mut s20 = State::genesis(p20).unwrap();
    let mut s10 = State::genesis(p10).unwrap();

    // Base allowance: 60/hr vs 20/20min (60/hr) vs 10/10min (60/hr).
    assert_eq!(s60.allowance_of(&u(1)), 60);
    assert_eq!(s20.allowance_of(&u(1)) * 3, 60);
    assert_eq!(s10.allowance_of(&u(1)) * 6, 60);

    // At 5,400 MINE staked: max allowance 600/hr across all three profiles.
    for s in [&mut s60, &mut s20, &mut s10] {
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
    assert_eq!(s20.allowance_of(&u(1)) * 3, 600);
    assert_eq!(s10.allowance_of(&u(1)) * 6, 600);
}

#[test]
fn live_migration_transition_epoch_preserves_day_era_and_cap_continuity() {
    let p60 = Params::settled_hourly(keys(), GENESIS_MS);
    let p20 = Params::settled(keys(), GENESIS_MS);
    let p10 = Params::settled_10min(keys(), GENESIS_MS);
    // Suppose a live hourly chain cuts over at UTC day boundary H_cut = 719 (end of day 29, 30 days in).
    let h_cut = 30 * 24 - 1; // 719
    let t_cut = GENESIS_MS + (h_cut + 1) * HOUR;
    let e0_20 = (h_cut + 1) * 3; // 2,160
    let e0_10 = (h_cut + 1) * 6; // 4,320

    assert_eq!(p20.epoch_at(t_cut), e0_20);
    assert_eq!(p60.day_of(h_cut + 1), p20.day_of(e0_20));
    assert_eq!(p60.era_of(h_cut + 1), p20.era_of(e0_20));
    assert_eq!(p60.minute_pool(h_cut + 1), p20.minute_pool(e0_20));

    assert_eq!(p10.epoch_at(t_cut), e0_10);
    assert_eq!(p60.day_of(h_cut + 1), p10.day_of(e0_10));
    assert_eq!(p60.era_of(h_cut + 1), p10.era_of(e0_10));
    assert_eq!(p60.minute_pool(h_cut + 1), p10.minute_pool(e0_10));
    // Exact remaining cap conservation: minted in V1 (epochs 0..=h_cut) + max remaining in V2 (e0..inf) == mined_cap.
    let v1_max = (h_cut + 1) as Amount * p60.epoch_pool;
    let v2_era0_rem = (p10.halving_epochs - e0_10) as Amount * p10.epoch_pool;
    let v2_later_eras = p10.epoch_pool * p10.halving_epochs as Amount; // sum_{k>=1} 2^-k * era0 = era0
    assert_eq!(v1_max + v2_era0_rem + v2_later_eras, p60.mined_cap);
    let v20_era0_rem = (p20.halving_epochs - e0_20) as Amount * p20.epoch_pool;
    let v20_later_eras = p20.epoch_pool * p20.halving_epochs as Amount;
    assert_eq!(v1_max + v20_era0_rem + v20_later_eras, p60.mined_cap);
}
