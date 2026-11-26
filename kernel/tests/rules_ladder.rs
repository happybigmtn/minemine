//! The ladder of tiers that moves by formula, grants stated in lowest buy-ins, and the changes
//! of a parameter on notice (GDD 9.3, "The ladder of tiers moves by formula"; 10.6; 10.7,
//! invariant 16), one rule a test.

mod common;

use common::*;
use mine_kernel::{ChainInput, Change, Effect, Item, Params, Refusal, TxBody, MINE};

/// Tables open after ten epochs in which one fleet account mined every minute alone, so one
/// account's share of a minute is 250 MINE and a person's day of 100 minutes is 25,000 MINE.
fn ladder(floor_buy_ins: u32) -> Chain {
    let mut p = settled();
    p.ladder_floor_buy_ins = floor_buy_ins;
    let mut c = Chain::new(p);
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    c
}

fn moved(effects: &[Effect]) -> Vec<(u8, u128)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::LadderMoved { moves, lowest } => Some((*moves, *lowest)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_ladder_stays_while_a_persons_day_buys_three_lowest_buy_ins() {
    let mut c = ladder(3);
    assert_eq!(
        c.s.ladder.share_sum / c.s.ladder.minutes as u128,
        250 * MINE
    );
    assert_eq!(moved(&c.goto(30, 0, vec![])), vec![]);
    assert_eq!(c.s.ladder.moves, 0);
    assert_eq!(c.s.buy_in(0), Some(MINE));
    // The period begins again.
    assert_eq!((c.s.ladder.since_day, c.s.ladder.minutes), (30, 0));
}

#[test]
fn the_ladder_moves_down_by_a_power_of_ten_when_a_persons_day_is_under_its_floor() {
    // A person's day is 25,000 MINE: under a floor of 30,000 lowest buy-ins of 1 MINE.
    let mut c = ladder(30_000);
    c.run(u(1), enter(LOWEST));
    c.run(u(2), enter(batched(2)));
    assert_eq!(c.s.holds.len(), 2);
    // Not before the thirtieth day.
    assert_eq!(moved(&c.goto(29, 23, vec![])), vec![]);
    let effects = c.goto(30, 0, vec![]);
    assert_eq!(moved(&effects), vec![(1, MINE / 10)]);
    // Every buy-in is a tenth of what it was, still 1 : 10 : 100 : 1,000.
    let ladder: Vec<_> = (0..5).map(|tier| c.s.buy_in(tier)).collect();
    assert_eq!(
        ladder,
        vec![
            Some(MINE / 10),
            Some(MINE),
            Some(10 * MINE),
            Some(100 * MINE),
            None
        ]
    );
    // Buy-ins held at the old price went back in full.
    assert!(c.s.holds.is_empty());
    assert_eq!(
        (c.mine_of(u(1)), c.mine_of(u(2))),
        (1_000 * MINE, 1_000 * MINE)
    );
    // A buy-in is now held at the new price.
    c.run(u(1), enter(LOWEST));
    assert_eq!(c.mine_of(u(1)), 1_000 * MINE - MINE / 10);
    // A grant is a fixed number of lowest buy-ins: twenty, and two for a daily light.
    assert_eq!(
        (c.s.grant(false), c.s.grant(true)),
        (2 * MINE, 2 * MINE / 10)
    );
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    );
    assert_eq!(c.mine_of(u(9)), 2 * MINE);

    // A period with no mined minute moves nothing.
    assert_eq!(moved(&c.goto(60, 0, vec![])), vec![]);
    // It never moves up: a person's day of 25,000 MINE is far over 30,000 buy-ins of 0.1 MINE
    // now, and the ladder stays where it is.
    c.mine(&[(u(3), ALL_MINUTES)]);
    assert_eq!(moved(&c.goto(90, 0, vec![])), vec![]);
    assert_eq!(c.s.ladder.moves, 1);
}

#[test]
fn the_ladder_stops_where_the_rake_would_no_longer_divide_a_buy_in_exactly() {
    let mut p = settled();
    p.tiers = vec![2_000, 20_000];
    p.first_grant = 40_000;
    p.daily_light = 4_000;
    // One unit a minute: a person's day of 100 minutes is 100 units, under three buy-ins.
    p.epoch_pool = 60;
    let mut c = Chain::new(p);
    c.mine(&[(fleet(0), 1)]);
    assert_eq!(moved(&c.goto(30, 0, vec![])), vec![(1, 200)]);
    c.mine(&[(fleet(0), 1)]);
    // A buy-in of 20 units would leave half a unit to places and to stakers.
    assert_eq!(moved(&c.goto(60, 0, vec![])), vec![]);
    assert_eq!(c.s.buy_in(0), Some(200));
}

#[test]
fn genesis_refuses_a_ladder_out_of_ratio_and_a_grant_that_is_not_whole_buy_ins() {
    let check = |change: fn(&mut Params)| {
        let mut p = settled();
        change(&mut p);
        p.check()
    };
    assert!(check(|_| {}).is_ok());
    assert!(check(|p| p.tiers = vec![MINE, 5 * MINE]).is_err());
    assert!(check(|p| p.first_grant = 3 * MINE / 2).is_err());
    assert!(check(|p| p.daily_light = MINE / 2).is_err());
}

#[test]
fn a_grant_does_not_halve_with_the_era() {
    let mut p = settled();
    p.halving_epochs = 24;
    p.epoch_pool = 15_000 * MINE * 625;
    let mut c = Chain::new(p);
    c.open_tables();
    c.goto(3, 0, vec![]);
    assert_eq!(c.s.params.era_of(c.s.epoch), 3);
    c.run(
        faucet_operator(),
        TxBody::FaucetGrant {
            to: u(9),
            daily: false,
        },
    );
    assert_eq!(c.mine_of(u(9)), 20 * MINE);
}

// ---- Changes on notice (GDD 10.6) ----

fn notice(change: Change, epoch: u64) -> Item {
    Item::Chain(ChainInput::Notice { change, epoch })
}

#[test]
fn a_change_announced_seven_days_ahead_holds_from_its_epoch() {
    let mut c = Chain::settled();
    let change = Change::FirstGrantsADay(7);
    c.ok(vec![notice(change, 7 * 24)]);
    assert_eq!(c.s.notices.len(), 1);
    let effects = c.goto(6, 23, vec![]);
    assert_eq!(count(&effects, |e| matches!(e, Effect::Changed(_))), 0);
    assert_eq!(c.s.params.first_grants_a_day, 500);
    let effects = c.goto(7, 0, vec![]);
    assert_eq!(count(&effects, |e| *e == Effect::Changed(change)), 1);
    assert_eq!(c.s.params.first_grants_a_day, 7);
    assert!(c.s.notices.is_empty());
}

#[test]
fn the_split_of_the_unburned_rake_changes_on_thirty_days_notice_and_the_burn_never() {
    let mut c = Chain::settled();
    c.open_tables();
    c.fund(&[(u(1), 4), (u(2), 4)]);
    assert_eq!(c.s.day, 0);
    c.ok(vec![notice(
        Change::RakeSplit {
            places_bps: 25,
            stakers_bps: 75,
        },
        31 * 24,
    )]);
    c.goto(31, 0, vec![]);
    c.seat(0, 1, LOWEST, &[u(1), u(2)]);
    let effects = c.settle(0, vec![98 * MINE / 100, 98 * MINE / 100]);
    let paid = the(&effects, |e| match e {
        Effect::TablePaid {
            burned,
            places,
            stakers,
            ..
        } => Some((*burned, *places, *stakers)),
        _ => None,
    });
    assert_eq!(paid, (2 * MINE / 100, MINE / 200, 3 * MINE / 200));
}

#[test]
fn a_change_with_too_little_notice_or_out_of_range_is_refused() {
    let mut c = Chain::settled();
    let why = Refusal::BadNotice;
    // Seven days for the counts of grants and the daily budgets.
    c.refuse_item(notice(Change::DailyLightsADay(1), 7 * 24 - 1), why);
    c.refuse_item(notice(Change::BotsDailyBudget(MINE), 0), why);
    // Thirty for what a staker has to price.
    c.refuse_item(notice(Change::CreditKeepPpb(1), 30 * 24 - 1), why);
    c.refuse_item(notice(Change::BoostExtraBps(1), 7 * 24), why);
    // The rake is 2% with half burned: the two unburned parts must still add up to 1%.
    c.refuse_item(
        notice(
            Change::RakeSplit {
                places_bps: 60,
                stakers_bps: 50,
            },
            30 * 24,
        ),
        why,
    );
    c.refuse_item(notice(Change::CreditKeepPpb(1_000_000_001), 30 * 24), why);
    // At most sixteen wait at once.
    for n in 0..16 {
        c.ok(vec![notice(Change::DailyLightsADay(n), 7 * 24)]);
    }
    c.refuse_item(notice(Change::DailyLightsADay(99), 7 * 24), why);
    // In the order announced: the last one holds.
    c.goto(7, 0, vec![]);
    assert_eq!(c.s.params.daily_lights_a_day, 15);
}

#[test]
fn a_rules_upgrade_notice_activates_at_its_height_and_refuses_unknown_versions() {
    use mine_kernel::{
        apply, apply_with_max_version, BlockInputs, PendingUpgrade, CURRENT_SCHEMA_VERSION,
        INITIAL_RULES_VERSION, MAX_SUPPORTED_RULES_VERSION,
    };

    let mut c = Chain::settled();
    assert_eq!(c.s.rules_version, INITIAL_RULES_VERSION);
    assert_eq!(c.s.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(c.s.pending_upgrade, None);
    assert_eq!(
        c.s.params.upgrade_lead_blocks, 3_024_000,
        "a week at 200 ms a block"
    );
    c.s.params.upgrade_lead_blocks = 3;
    let up = |rules_version, height| {
        notice(
            Change::RulesUpgrade {
                rules_version,
                height,
            },
            0,
        )
    };

    // Refused: cancelling when nothing waits, skipping a version (no binary may ever know it, and
    // the chain would stop for good), and a height closer than the lead.
    c.refuse_item(
        up(INITIAL_RULES_VERSION, c.s.height + 10),
        Refusal::BadNotice,
    );
    c.refuse_item(up(3, c.s.height + 10), Refusal::BadNotice);
    c.refuse_item(up(u32::MAX, c.s.height + 10), Refusal::BadNotice);
    c.refuse_item(up(2, c.s.height + 1), Refusal::BadNotice);

    // A scheduled upgrade can be cancelled by naming the version already active.
    let fx = c.ok(vec![up(2, c.s.height + 50)]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::UpgradeScheduled {
            rules_version: 2,
            ..
        }
    )));
    let fx = c.ok(vec![up(INITIAL_RULES_VERSION, 0)]);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::UpgradeCancelled {
            rules_version: 2,
            ..
        }
    )));
    assert_eq!(c.s.pending_upgrade, None);

    // Schedule version 2 for `target`, as near as the lead allows.
    let target = c.s.height + 4;
    let fx = c.ok(vec![up(2, target)]);
    assert!(fx.contains(&Effect::UpgradeScheduled {
        rules_version: 2,
        height: target,
    }));
    assert_eq!(
        c.s.pending_upgrade,
        Some(PendingUpgrade {
            rules_version: 2,
            height: target,
            not_before_ms: 0,
        })
    );
    // A second upgrade notice while one is already pending is refused.
    c.refuse_item(up(2, target + 10), Refusal::BadNotice);

    // Blocks before `target` continue running under version 1 and leave `pending_upgrade` intact.
    while c.s.height + 1 < target {
        c.ok(vec![]);
        assert_eq!(c.s.rules_version, INITIAL_RULES_VERSION);
        assert!(c.s.pending_upgrade.is_some());
    }
    assert_eq!(c.s.height, target - 1);
    assert_eq!(MAX_SUPPORTED_RULES_VERSION, 2);
    assert_eq!(
        c.s.unsupported_upgrade_at_next_height_for(1),
        Some(PendingUpgrade {
            rules_version: 2,
            height: target,
            not_before_ms: 0,
        })
    );
    assert_eq!(c.s.unsupported_upgrade_at_next_height(), None);
    assert_eq!(c.s.unsupported_upgrade_at_next_height_for(2), None);

    // At `target`, a binary supporting only version 1 refuses the block whole with
    // `Refusal::UnsupportedRulesVersion` and leaves state untouched at `target - 1`.
    let block_at_target = BlockInputs {
        height: target,
        time_ms: c.s.time_ms + 1_000,
        beacon: None,
        seed: [0; 32],
        items: vec![],
    };
    let (after_old, old_fx) = apply_with_max_version(&c.s, &block_at_target, 1);
    assert_eq!(
        old_fx,
        vec![Effect::BlockRefused(Refusal::UnsupportedRulesVersion)]
    );
    assert_eq!(after_old, c.s, "state must stay untouched at height - 1");

    // This binary (`MAX_SUPPORTED_RULES_VERSION == 2`) activates version 2 deterministically at
    // `target`, clears `pending_upgrade`, emits `Effect::RulesActivated`, and preserves schema 1.
    let (after_new, new_fx) = apply(&c.s, &block_at_target);
    assert_eq!(after_new.height, target);
    assert_eq!(after_new.rules_version, 2);
    assert_eq!(after_new.pending_upgrade, None);
    assert!(new_fx.contains(&Effect::RulesActivated {
        rules_version: 2,
        height: target,
    }));
    assert_eq!(after_new.schema_version, CURRENT_SCHEMA_VERSION);

    // Scheduling version 3 (above `MAX_SUPPORTED_RULES_VERSION = 2`) is refused at its activation
    // height by this binary, leaving state untouched at `target_v3 - 1`.
    c.s = after_new;
    let target_v3 = c.s.height + 4;
    let fx_v3 = c.ok(vec![up(3, target_v3)]);
    assert!(fx_v3.contains(&Effect::UpgradeScheduled {
        rules_version: 3,
        height: target_v3,
    }));
    while c.s.height + 1 < target_v3 {
        c.ok(vec![]);
        assert_eq!(c.s.rules_version, 2);
    }
    assert_eq!(
        c.s.unsupported_upgrade_at_next_height(),
        Some(PendingUpgrade {
            rules_version: 3,
            height: target_v3,
            not_before_ms: 0,
        })
    );
    let block_at_v3 = BlockInputs {
        height: target_v3,
        time_ms: c.s.time_ms + 1_000,
        beacon: None,
        seed: [0; 32],
        items: vec![],
    };
    let (after_v3_refused, v3_refused_fx) = apply(&c.s, &block_at_v3);
    assert_eq!(
        v3_refused_fx,
        vec![Effect::BlockRefused(Refusal::UnsupportedRulesVersion)]
    );
    assert_eq!(after_v3_refused, c.s);
}
