//! FR24-035 O(1) epoch settlement & bounded LP maturation scale budget + lazy-settlement parity.

use mine_kernel::invariants::check_state;
use mine_kernel::spot::{SpotLpReward, MAX_LP_MATURATIONS_PER_CALL};
use mine_kernel::staking::{ve_weight_at, VeLock, VePool, MONTH_MS};
use mine_kernel::{
    apply_in_place, fee_router, AccountId, BlockInputs, Effect, Item, Params, ProjectKeys,
    RuleAccount, SpotAsset, StakeToken, State, Tx, TxBody, MINE,
};
use std::collections::BTreeMap;

fn acct(byte: u8) -> AccountId {
    AccountId([byte; 32])
}

fn account_n(i: usize) -> AccountId {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
    AccountId(bytes)
}

fn test_keys() -> ProjectKeys {
    ProjectKeys {
        treasury: acct(10),
        faucet_operator: acct(11),
        bots: vec![acct(12)],
        fleet: vec![acct(13)],
    }
}

fn test_params(genesis_ms: u64) -> Params {
    let mut p = Params::settled(test_keys(), genesis_ms);
    p.faucet_opens_at = 0;
    p.tables_open_at = 0;
    p.staking_after_days = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 2;
    p.ve_min_weight = 100 * MINE * (30 * 86_400);
    p
}

fn fund_from_investors(s: &mut State, who: AccountId, amount: u128) {
    assert!(s.rule[RuleAccount::Investors.index()] >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn tx(s: &State, signer: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [7u8; 32],
        beacon: None,
        items,
    };
    let fx = apply_in_place(s, &inputs);
    if let Err(breach) = check_state(s) {
        panic!("invariant breach at height {}: {:?}", s.height, breach);
    }
    fx
}

#[test]
fn fr24_035_lp_maturation_bounded_at_100k_positions_and_immediate_for_actor() {
    let genesis_ms = 1_800_000_000_000;
    let mut p = test_params(genesis_ms);
    let million = 1_000_000 * MINE;
    p.drop_graduation_enabled = false;
    p.spot_genesis_pool_mine = 10 * million;
    p.grad_treasury_mine -= 60 * million;
    let mut s = State::genesis(p.clone()).unwrap();
    let asset = SpotAsset::Edge;

    let actor = acct(200);
    fund_from_investors(&mut s, actor, 50 * MINE);
    let reserve_seed = 1_000 * MINE;
    assert!(s.rule[RuleAccount::Investors.index()] >= reserve_seed);
    s.rule[RuleAccount::Investors.index()] -= reserve_seed;

    let mut pool = s.spot_pools[&asset];
    pool.lp_reward_reserve = reserve_seed;
    let n: usize = 100_000;
    let mature_epoch = 5;
    for i in 0..n {
        let who = account_n(i);
        let shares = 100 * MINE;
        s.spot_lp.insert((asset, who), shares);
        s.spot_lp_rewards.insert(
            (asset, who),
            SpotLpReward {
                eligible_shares: 0,
                pending_shares: shares,
                pending_eligible_epoch: mature_epoch,
                reward_index: 0,
                accrued_mine: 0,
            },
        );
        s.spot_lp_maturities.insert((asset, mature_epoch, who));
        pool.lp_supply += shares;
    }

    // Put `actor` strictly past the first 64 keys at `(asset, mature_epoch, actor)`.
    let actor_id = AccountId([0xfeu8; 32]);
    let actor_shares = 200 * MINE;
    s.spot_lp.insert((asset, actor_id), actor_shares);
    s.spot_lp_rewards.insert(
        (asset, actor_id),
        SpotLpReward {
            eligible_shares: 0,
            pending_shares: actor_shares,
            pending_eligible_epoch: mature_epoch,
            reward_index: 0,
            accrued_mine: 10 * MINE,
        },
    );
    s.spot_lp_maturities
        .insert((asset, mature_epoch, actor_id));
    pool.lp_supply += actor_shares;
    s.spot_pools.insert(asset, pool);
    fund_from_investors(&mut s, actor_id, 50 * MINE);

    // Advance clock to mature_epoch cleanly.
    s.epoch = mature_epoch;
    s.time_ms = genesis_ms + mature_epoch * p.epoch_ms;

    let before_mat_count = s.spot_lp_maturities.len();
    assert_eq!(before_mat_count, n + 1);

    let t0 = std::time::Instant::now();
    let claim_item = tx(&s, actor_id, TxBody::SpotClaimLpRewards { asset });
    let next_ms = s.time_ms + 1_000;
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms: next_ms,
        seed: [7u8; 32],
        beacon: None,
        items: vec![claim_item],
    };
    let fx = apply_in_place(&mut s, &inputs);
    let elapsed = t0.elapsed();
    if let Err(breach) = check_state(&s) {
        panic!("invariant breach at height {}: {:?}", s.height, breach);
    }

    assert!(
        fx.contains(&Effect::SpotLpRewardsClaimed {
            asset,
            account: actor_id,
            amount: 10 * MINE,
        }),
        "actor claim should succeed cleanly: {fx:?}"
    );
    assert_eq!(
        s.spot_lp_rewards[&(asset, actor_id)].pending_shares,
        0,
        "claiming actor's own pending shares must mature immediately regardless of 100k queue"
    );
    assert_eq!(
        s.spot_lp_rewards[&(asset, actor_id)].eligible_shares,
        actor_shares
    );
    let matured_count = before_mat_count - s.spot_lp_maturities.len();
    assert_eq!(
        matured_count,
        MAX_LP_MATURATIONS_PER_CALL + 1,
        "expected exactly {MAX_LP_MATURATIONS_PER_CALL} batch maturations + 1 actor maturation"
    );
    assert!(
        elapsed.as_millis() < 200,
        "bounded maturation took too long on 100k LPs: {elapsed:?}"
    );
}

#[test]
fn fr24_035_ve_staking_epoch_settlement_is_o1_at_100k_locks() {
    let genesis_ms = 1_800_000_000_000;
    let mut p = test_params(genesis_ms);
    p.ve_min_weight = 0;
    let mut s = State::genesis(p.clone()).unwrap();

    // Seed 100,000 VeLocks sharing common epoch schedule directly in state + pool.
    let n: usize = 100_000;
    let per_lock = 10 * MINE;
    let total_locked = (n as u128) * per_lock;
    assert!(s.rule[RuleAccount::Investors.index()] >= total_locked + 1_000 * MINE);
    s.rule[RuleAccount::Investors.index()] -= total_locked + 1_000 * MINE;

    let w_each = per_lock * u128::from(u64::from(p.max_months) * mine_kernel::staking::MONTH_SECS);
    let template_lock = VeLock {
        amount: per_lock,
        unlock_ms: genesis_ms + 60 * MONTH_MS,
        auto_extend: true,
        eligible_epoch: 1,
        claimable_mine: 0,
        pending_amount: 0,
        pending_eligible_epoch: 0,
        next_earn_epoch: 0,
        origin: mine_kernel::LockOrigin::Standard,
        loss_claim_amount: 0,
    };
    let mut bias = [0u64; 4];
    let total_w = w_each * (n as u128);
    bias[0] = total_w as u64;
    bias[1] = (total_w >> 64) as u64;

    s.ve_pools.insert(
        StakeToken::Mine,
        VePool {
            total_locked,
            pending_fees: 1_000 * MINE,
            next_settle_epoch: 1,
            active_bias: bias,
            ..VePool::default()
        },
    );
    for i in 0..n {
        s.ve_locks
            .insert((StakeToken::Mine, account_n(i)), template_lock);
    }
    s.ve_epoch_snapshots.insert(
        (StakeToken::Mine, 1),
        mine_kernel::staking::VeEpochSnapshot {
            acc_r: [0; 4],
            acc_er: [0; 4],
            refs: n as u64,
        },
    );
    s.epoch = 1;
    s.time_ms = genesis_ms + p.epoch_ms;

    // Settle epoch 1 across 100,000 locks — must run in O(1) without scanning `s.ve_locks`!
    let t0 = std::time::Instant::now();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms: genesis_ms + 2 * p.epoch_ms,
        seed: [3u8; 32],
        beacon: None,
        items: vec![],
    };
    let fx = apply_in_place(&mut s, &inputs);
    let elapsed = t0.elapsed();

    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::VeEpochSettled {
            token: StakeToken::Mine,
            distributed,
            ..
        } if *distributed > 999 * MINE
    )));
    assert!(
        elapsed.as_millis() < 100,
        "100k VeLock epoch settlement must be O(1), took {elapsed:?}"
    );
    let expected_share = s.ve_pools[&StakeToken::Mine].settled_fees / (n as u128);
    let got_share = mine_kernel::staking::pending_claimable(&s, StakeToken::Mine, account_n(42));
    assert!(
        got_share.abs_diff(expected_share) <= 1,
        "pro-rata share mismatch: got={got_share} expected={expected_share}"
    );
}

#[test]
fn fr24_035_lazy_accumulator_matches_eager_weight_oracle_across_lifecycles() {
    let genesis_ms = 1_800_000_000_000;
    let mut p = test_params(genesis_ms);
    let million = 1_000_000 * MINE;
    p.drop_graduation_enabled = false;
    p.spot_genesis_pool_mine = 10 * million;
    p.grad_treasury_mine -= 60 * million;
    let mut s = State::genesis(p.clone()).unwrap();
    let t_open = genesis_ms + 1_000;
    let alice = acct(1);
    let bob = acct(2);
    let carol = acct(3);
    for who in [alice, bob, carol] {
        fund_from_investors(&mut s, who, 10_000 * MINE);
    }

    // Epoch 0:
    // - Alice: auto_extend 2000 MINE (eligible e=1, warmup ends e=2)
    // - Bob: 3-month fixed 3000 MINE
    // - Carol: 60-month fixed 1500 MINE
    let tx_a = tx(
        &s,
        alice,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 2_000 * MINE,
            months: 60,
            auto_extend: true,
        },
    );
    let tx_b = tx(
        &s,
        bob,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 3_000 * MINE,
            months: 3,
            auto_extend: false,
        },
    );
    let tx_c = tx(
        &s,
        carol,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 1_500 * MINE,
            months: 60,
            auto_extend: false,
        },
    );
    step(&mut s, t_open, vec![tx_a, tx_b, tx_c]);

    let mut oracle_claim: BTreeMap<AccountId, u128> = BTreeMap::new();
    let actors = [alice, bob, carol];

    for step_idx in 0..10u64 {
        let mut route_fx = vec![];
        let fee = u128::from(100 + step_idx * 17) * MINE;
        assert!(s.rule[RuleAccount::Investors.index()] >= fee);
        s.rule[RuleAccount::Investors.index()] -= fee;
        fee_router::route(&mut s, StakeToken::Mine, fee, &mut route_fx).unwrap();

        let next_epoch = if step_idx == 6 {
            s.epoch + 3
        } else {
            s.epoch + 1
        };
        let target_ms = genesis_ms + next_epoch * p.epoch_ms;
        let settled_epoch = next_epoch - 1;
        let boundary_ms = genesis_ms + next_epoch * p.epoch_ms;

        let pending_before = s
            .ve_pools
            .get(&StakeToken::Mine)
            .map_or(0, |vp| vp.pending_fees);

        step(&mut s, target_ms, vec![]);

        let mut weights = Vec::new();
        let mut total_w = 0u128;
        for &who in &actors {
            if let Some(lock) = s.ve_locks.get(&(StakeToken::Mine, who)) {
                if lock.eligible_epoch <= settled_epoch {
                    let mut el = *lock;
                    if settled_epoch < lock.pending_eligible_epoch {
                        el.amount = lock.amount.saturating_sub(lock.pending_amount);
                    }
                    let w = ve_weight_at(&el, boundary_ms, p.max_months);
                    if w > 0 && w >= p.ve_min_weight {
                        total_w += w;
                        weights.push((who, w));
                    }
                }
            }
        }
        assert_eq!(
            s.ve_pools[&StakeToken::Mine].last_total_weight, total_w,
            "O(1) active_bias - active_slope * settled_epoch must equal eager ve_weight_at sum at epoch {settled_epoch}"
        );
        if pending_before > 0 && total_w > 0 {
            for (who, w) in weights {
                let expected = mine_kernel::num::mul_div(pending_before, w, total_w);
                *oracle_claim.entry(who).or_insert(0) += expected;
            }
        }

        if step_idx == 2 {
            let claim_c = tx(
                &s,
                carol,
                TxBody::VeClaim {
                    token: StakeToken::Mine,
                },
            );
            let topup_a = tx(
                &s,
                alice,
                TxBody::VeLock {
                    token: StakeToken::Mine,
                    amount: 500 * MINE,
                    months: 60,
                    auto_extend: true,
                },
            );
            let next_ms = s.time_ms + 1_000;
            step(&mut s, next_ms, vec![claim_c, topup_a]);
        } else if step_idx == 4 {
            let off_a = tx(
                &s,
                alice,
                TxBody::VeSetAutoExtend {
                    token: StakeToken::Mine,
                    enabled: false,
                },
            );
            let ext_b = tx(
                &s,
                bob,
                TxBody::VeExtend {
                    token: StakeToken::Mine,
                    months: 12,
                },
            );
            let next_ms = s.time_ms + 1_000;
            step(&mut s, next_ms, vec![off_a, ext_b]);
        }
    }

    for &who in &actors {
        let onchain_pending = mine_kernel::staking::pending_claimable(&s, StakeToken::Mine, who);
        let initial_mine = 10_000 * MINE;
        let spent_in_locks = s.ve_locks[&(StakeToken::Mine, who)].amount;
        let already_claimed = s.accounts[&who].mine + spent_in_locks - initial_mine;
        let total_earned = onchain_pending + already_claimed;
        let oracle_earned = oracle_claim.get(&who).copied().unwrap_or(0);
        let diff = total_earned.abs_diff(oracle_earned);
        assert!(
            diff <= 1_000,
            "account {who:?} earned mismatch: onchain={total_earned} vs oracle={oracle_earned} (diff={diff})"
        );
    }

    // Fast-forward past Bob's 12-month unlock and verify clean VeWithdraw.
    let bob_unlock = s.ve_locks[&(StakeToken::Mine, bob)].unlock_ms + p.epoch_ms;
    let wd_b = tx(
        &s,
        bob,
        TxBody::VeWithdraw {
            token: StakeToken::Mine,
        },
    );
    step(&mut s, bob_unlock, vec![wd_b]);
    assert!(!s.ve_locks.contains_key(&(StakeToken::Mine, bob)));
}
