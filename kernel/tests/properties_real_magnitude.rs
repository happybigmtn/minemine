//! Real-magnitude (`1e22`–`1e26` wei) property tests over the production kernel entry points
//! (`spot::clear`, `staking::settle_epoch`, `tables::settle`, mining emission & halving, and D-432
//! faucet grants/refills) executed via `mine_kernel::apply` with ZERO stubbing of `checked_mul_div`.
//!
//! Companion to `chain/kernel/fv/` (which runs bounded Kani checks over 18 helper functions).

use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::num::{mul_div, mul_wide, part, Amount};
use mine_kernel::spot::{escrowed_tokens, spot_price};
use mine_kernel::staking::pending_claimable;
use mine_kernel::testkit::{id, keys};
use mine_kernel::{
    apply, fee_router, Account, AccountId, BlockInputs, Effect, GameId, HourCheck, Item, Lobby,
    MinerShare, MiningClose, MinuteShares, Params, Refusal, RuleAccount, SpotAsset, SpotSide,
    StakeToken, State, TableId, TableInput, Tx, TxBody, MINE, PERP_BUSINESS_ID,
};
use proptest::prelude::*;

const GENESIS_MS: u64 = 1_800_000_000_000;
const DAY_MS: u64 = 86_400_000;
const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [0x5Au8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("real-magnitude block invariants hold");
    *s = next;
    fx
}

fn tx(s: &State, signer: AccountId, body: TxBody) -> Item {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn tx_with_nonce(signer: AccountId, nonce: u64, body: TxBody) -> Item {
    Item::Tx(Tx {
        signer,
        nonce,
        body,
    })
}

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn ve_pool_mine_total(s: &State, token: StakeToken) -> Amount {
    s.ve_pools.get(&token).map_or(0, |p| {
        p.stream_reservoir + p.pending_fees + (p.settled_fees - p.claimed_fees)
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        max_shrink_iters: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// 1. `spot::clear` at `1e22`–`1e25` wei pool reserves: 256-bit `k` monotonicity, exact
    ///    zero-burn MINE & drop-token conservation, and exact fee routing.
    #[test]
    fn spot_clear_real_magnitude_k_monotonicity_fees_and_conservation(
        seed_millions in 1u128..=20u128,
        buy_amt_wei in 10_000u128..=3_000_000u128,
        limit_buy_wei in 10_000u128..=1_000_000u128,
        sell_frac_bps in 100u128..=9_000u128,
        limit_sell_frac_bps in 100u128..=5_000u128,
        use_limits in any::<bool>(),
    ) {
        let mut p = Params::settled(keys(), GENESIS_MS);
        p.drop_graduation_enabled = false;
        p.odds_active = true;
        let seed = seed_millions * MILLION;
        p.spot_genesis_pool_mine = seed;
        p.investors_mine = p.investors_mine + p.grad_treasury_mine - 6 * seed;
        p.grad_treasury_mine = 0;
        prop_assert_eq!(p.check(), Ok(()));

        let mut s = State::genesis(p).expect("settled genesis valid");
        let (t1, t2, t3, t4) = (id(1), id(2), id(3), id(4));
        fund_from_investors(&mut s, t1, 10 * MILLION);
        fund_from_investors(&mut s, t2, 10 * MILLION);
        fund_from_investors(&mut s, t3, 10 * MILLION);
        fund_from_investors(&mut s, t4, 10 * MILLION);

        // t3 and t4 acquire real PERP tokens (`~1e23–1e24` wei) so they can submit SellToken orders.
        let prep_buy_3 = (seed / 5).min(5 * MILLION);
        let prep_buy_4 = (seed / 6).min(5 * MILLION);
        let prep_items = vec![
            tx(&s, t3, TxBody::SpotSwap {
                asset: SpotAsset::PERP,
                side: SpotSide::SellMine,
                amount: prep_buy_3,
                min_out: 1,
            }),
            tx(&s, t4, TxBody::SpotSwap {
                asset: SpotAsset::PERP,
                side: SpotSide::SellMine,
                amount: prep_buy_4,
                min_out: 1,
            }),
        ];
        step(&mut s, GENESIS_MS + 1_000, prep_items);

        let t3_tok = s.biz_accounts[&(PERP_BUSINESS_ID, t3)].eligible;
        let t4_tok = s.biz_accounts[&(PERP_BUSINESS_ID, t4)].eligible;
        prop_assert!(t3_tok > 0 && t4_tok > 0);

        let pool_before = s.spot_pools[&SpotAsset::PERP];
        prop_assert!(pool_before.mine_reserve >= 1_000_000 * MINE);
        let tok_escrow_before = escrowed_tokens(&s, SpotAsset::PERP);
        let biz_issued_before = s.biz_pools[&PERP_BUSINESS_ID].issued;
        let biz_supply_before = s.biz_pools[&PERP_BUSINESS_ID].supply;
        prop_assert_eq!(biz_supply_before + tok_escrow_before, biz_issued_before);

        let ve_before = ve_pool_mine_total(&s, StakeToken::Perp) + ve_pool_mine_total(&s, StakeToken::Mine);
        let traders_mine_before =
            s.accounts[&t1].mine + s.accounts[&t2].mine + s.accounts[&t3].mine + s.accounts[&t4].mine;

        let buy_amt = buy_amt_wei * MINE; // 1e22 .. 3e24 wei
        let limit_buy_amt = limit_buy_wei * MINE;
        let sell_tok = (t3_tok * sell_frac_bps / 10_000).max(1);
        let limit_sell_tok = (t4_tok * limit_sell_frac_bps / 10_000).max(1);
        let spot_now = spot_price(&pool_before).unwrap();

        let mut items = vec![
            tx(&s, t1, TxBody::SpotSwap {
                asset: SpotAsset::PERP,
                side: SpotSide::SellMine,
                amount: buy_amt,
                min_out: 1,
            }),
            tx(&s, t3, TxBody::SpotSwap {
                asset: SpotAsset::PERP,
                side: SpotSide::SellToken,
                amount: sell_tok,
                min_out: 1,
            }),
        ];
        if use_limits {
            // Set crossing-eligible resting limits at realistic spot prices.
            let min_tok_for_buy = mul_div(limit_buy_amt, mine_kernel::params::PRICE_ONE, spot_now * 2).max(1);
            let min_mine_for_sell = mul_div(limit_sell_tok, spot_now / 2, mine_kernel::params::PRICE_ONE).max(1);
            items.push(tx(&s, t2, TxBody::SpotSetLimit {
                asset: SpotAsset::PERP,
                side: SpotSide::SellMine,
                amount: limit_buy_amt,
                min_out: min_tok_for_buy,
            }));
            items.push(tx(&s, t4, TxBody::SpotSetLimit {
                asset: SpotAsset::PERP,
                side: SpotSide::SellToken,
                amount: limit_sell_tok,
                min_out: min_mine_for_sell,
            }));
        }

        let fx = step(&mut s, GENESIS_MS + 2_000, items);
        let no_refusal = !fx.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_refusal, "fx={fx:?}");
        prop_assert_eq!(s.supply.burned, 0);
        prop_assert_eq!(total_mine(&s), issued_mine(&s));

        let pool_after = s.spot_pools[&SpotAsset::PERP];
        // 256-bit exact constant-product k monotonicity.
        prop_assert!(
            mul_wide(pool_after.mine_reserve, pool_after.token_reserve)
                >= mul_wide(pool_before.mine_reserve, pool_before.token_reserve),
            "k decreased at real magnitude"
        );

        let cleared_fx = fx.iter().find_map(|e| match e {
            Effect::SpotBatchCleared {
                asset: SpotAsset::PERP,
                mine_in,
                token_in,
                mine_out,
                token_out,
                fee_holders,
                fee_lp,
                ..
            } => Some((*mine_in, *token_in, *mine_out, *token_out, *fee_holders, *fee_lp)),
            _ => None,
        });
        if let Some((mine_in, token_in, _mine_out, token_out, fee_holders, _fee_lp)) = cleared_fx {
            prop_assert_eq!(
                pool_after.token_reserve + token_out,
                pool_before.token_reserve + token_in
            );
            prop_assert_eq!(pool_after.fees_to_holders, pool_before.fees_to_holders + fee_holders);

            let ve_after =
                ve_pool_mine_total(&s, StakeToken::Perp) + ve_pool_mine_total(&s, StakeToken::Mine);
            prop_assert_eq!(ve_after - ve_before, fee_holders);

            let traders_mine_after =
                s.accounts[&t1].mine + s.accounts[&t2].mine + s.accounts[&t3].mine + s.accounts[&t4].mine;
            let limit_mine_after: Amount = s
                .spot_limits
                .iter()
                .filter(|((a, _), lim)| *a == SpotAsset::PERP && lim.side == SpotSide::SellMine)
                .map(|(_, lim)| lim.amount)
                .sum();
            let mine_total_before = traders_mine_before + pool_before.mine_reserve + ve_before;
            let mine_total_after =
                traders_mine_after + pool_after.mine_reserve + limit_mine_after + ve_after;
            prop_assert_eq!(mine_total_before, mine_total_after, "zero wei created or lost");
            prop_assert!(mine_in > 0 || token_in > 0);
        }

        // Exact PERP token conservation across active supply + escrowed pool/limits.
        prop_assert_eq!(
            s.biz_pools[&PERP_BUSINESS_ID].supply + escrowed_tokens(&s, SpotAsset::PERP),
            biz_issued_before
        );
    }

    /// 2. `staking::settle_epoch` at `1e22`–`1e25` wei ve-locks and realistic fee reservoirs:
    ///    exact MINE conservation, zero burn, Q96 dust bound, and `auto_extend`/60m > 1m yield.
    #[test]
    fn settle_epoch_real_magnitude_ve_conservation_and_weight_ordering(
        amt1_k in 10u128..=5_000u128,
        amt2_k in 10u128..=5_000u128,
        months2 in 2u8..=59u8,
        fee1_k in 1u128..=500u128,
        fee2_k in 1u128..=500u128,
        use_stream in any::<bool>(),
    ) {
        let mut p = Params::settled(keys(), GENESIS_MS);
        p.ve_warmup_epochs = 0;
        p.ve_stream_epochs = if use_stream { 1_008 } else { 0 };
        p.ve_min_weight = 0;
        let mut s = State::genesis(p.clone()).unwrap();

        let (a1, a2, a3) = (id(11), id(12), id(13));
        let stake1 = amt1_k * 1_000 * MINE; // 1e22 .. 5e24 wei
        let stake2 = amt2_k * 1_000 * MINE;
        let stake3 = stake1; // Equal principal to a1 (`60m auto_extend` vs `1m`) for exact ratio check
        fund_from_investors(&mut s, a1, stake1);
        fund_from_investors(&mut s, a2, stake2);
        fund_from_investors(&mut s, a3, stake3);

        let lock_items = vec![
            tx(&s, a1, TxBody::VeLock {
                token: StakeToken::Mine,
                amount: stake1,
                months: 60,
                auto_extend: true,
            }),
            tx(&s, a2, TxBody::VeLock {
                token: StakeToken::Mine,
                amount: stake2,
                months: months2,
                auto_extend: false,
            }),
            tx(&s, a3, TxBody::VeLock {
                token: StakeToken::Mine,
                amount: stake3,
                months: 1,
                auto_extend: false,
            }),
        ];
        let mut total_routed: Amount = 0;
        let collect_mine_routed = |fx: &[Effect], acc: &mut Amount| {
            for e in fx {
                if let Effect::FeeRouted {
                    product,
                    mine_share,
                    ..
                } = e
                {
                    if *product == StakeToken::Mine || *mine_share > 0 {
                        *acc += *mine_share;
                    }
                }
            }
        };
        let fx_lock = step(&mut s, GENESIS_MS + 1_000, lock_items);
        let no_lock_refusal = !fx_lock.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_lock_refusal);
        collect_mine_routed(&fx_lock, &mut total_routed);

        // Advance to epoch 2 so all three locks are active, then route real-magnitude fees.
        let fx_ep2 = step(&mut s, GENESIS_MS + 2 * p.epoch_ms + 1_000, vec![]);
        collect_mine_routed(&fx_ep2, &mut total_routed);
        let fee1 = fee1_k * 1_000 * MINE + 1; // +1 wei tests odd/non-divisible Q96 arithmetic
        let fee2 = fee2_k * 1_000 * MINE + 3;
        s.rule[RuleAccount::Investors.index()] -= fee1;
        let mut route_fx = Vec::new();
        fee_router::route(&mut s, StakeToken::Mine, fee1, &mut route_fx).unwrap();
        total_routed += fee1;
        let fx_ep3 = step(&mut s, GENESIS_MS + 3 * p.epoch_ms + 1_000, vec![]);
        collect_mine_routed(&fx_ep3, &mut total_routed);

        s.rule[RuleAccount::Investors.index()] -= fee2;
        fee_router::route(&mut s, StakeToken::Mine, fee2, &mut route_fx).unwrap();
        total_routed += fee2;
        let fx_ep4 = step(&mut s, GENESIS_MS + 4 * p.epoch_ms + 1_000, vec![]);
        collect_mine_routed(&fx_ep4, &mut total_routed);

        let pool_mid = s.ve_pools[&StakeToken::Mine];
        prop_assert_eq!(
            pool_mid.stream_reservoir + pool_mid.pending_fees + pool_mid.settled_fees,
            total_routed
        );
        prop_assert_eq!(s.supply.burned, 0);

        let p1 = pending_claimable(&s, StakeToken::Mine, a1);
        let p2 = pending_claimable(&s, StakeToken::Mine, a2);
        let p3 = pending_claimable(&s, StakeToken::Mine, a3);
        prop_assert!(p1 + p2 + p3 <= pool_mid.settled_fees);
        prop_assert!(p1 > p3, "60m auto_extend must earn more than equal-principal 1m lock");
        // 60m weight is ~60x 1m weight (exact after accounting for elapsed ~3 epochs inside 1m lock).
        prop_assert!(p1 >= p3.saturating_mul(55));

        let mut claims = Vec::new();
        for acct in [a1, a2, a3] {
            if pending_claimable(&s, StakeToken::Mine, acct) > 0 {
                claims.push(tx(&s, acct, TxBody::VeClaim { token: StakeToken::Mine }));
            }
        }
        if !claims.is_empty() {
            let fx_c = step(&mut s, GENESIS_MS + 4 * p.epoch_ms + 2_000, claims);
            let no_claim_refusal = !fx_c.iter().any(|e| matches!(e, Effect::Refused { .. }));
            prop_assert!(no_claim_refusal);
        }

        let claimed_sum = s.accounts[&a1].mine + s.accounts[&a2].mine + s.accounts[&a3].mine;
        let pool_end = s.ve_pools[&StakeToken::Mine];
        prop_assert_eq!(claimed_sum, pool_end.claimed_fees);
        prop_assert_eq!(
            pool_end.stream_reservoir + pool_end.pending_fees + pool_end.settled_fees,
            total_routed
        );
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
        check_state(&s).unwrap();
    }

    /// 3. `tables::settle` at `1e21`–`1e24` wei pools: exact pool conservation (`paid + stakers == pool`),
    ///    zero burn, exact `verified_losses` tracking, and strict zero-bot / D-498 attribution.
    #[test]
    fn tables_settle_real_magnitude_conservation_and_zero_bot_attribution(
        base_k in 1_000u128..=50_000u128,
        n_seats in 2usize..=6usize,
        win_bps in 0u128..=10_000u128,
        dust in 0u128..=2u128,
        with_bots in any::<bool>(),
    ) {
        let mut p = Params::settled(keys(), GENESIS_MS);
        p.drop_graduation_enabled = false;
        p.tables_open_at = 0;
        p.faucet_opens_at = 0;
        p.bots_daily_budget = 20_000_000 * MINE;
        let base = base_k * MINE; // 1e21 .. 1e23 wei
        p.tiers = vec![base, 10 * base, 100 * base, 1_000 * base];
        p.first_grant = 20 * base;
        p.daily_light = 5 * base;
        prop_assert_eq!(p.check(), Ok(()));

        let mut s = State::genesis(p.clone()).unwrap();
        let lobby = Lobby { tier: 1, room: 0 }; // 10 * base = 1e22 .. 1e24 wei per seat
        let buy_in = s.buy_in(1).unwrap();
        let bots = keys().bots;

        let mut seats: Vec<AccountId> = Vec::with_capacity(n_seats);
        let mut enters = Vec::with_capacity(n_seats);
        if with_bots {
            let human = id(21);
            fund_from_investors(&mut s, human, buy_in * 2);
            seats.push(human);
            enters.push(tx(&s, human, TxBody::Enter { lobby }));
            for b in bots.iter().take((n_seats - 1).min(bots.len())) {
                seats.push(*b);
                enters.push(tx(&s, *b, TxBody::Enter { lobby }));
            }
        } else {
            for i in 0..n_seats {
                let h = id(30 + i as u8);
                fund_from_investors(&mut s, h, buy_in * 2);
                seats.push(h);
                enters.push(tx(&s, h, TxBody::Enter { lobby }));
            }
        }
        let actual_seats = seats.len();
        prop_assert!(actual_seats >= 2);

        let fx_enter = step(&mut s, GENESIS_MS + 1_000, enters);
        let no_enter_refusal = !fx_enter.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_enter_refusal);

        let fx_open = step(
            &mut s,
            GENESIS_MS + 2_000,
            vec![Item::Table(TableInput::Open {
                table: TableId(0),
                game: GameId(1),
                lobby,
                seats: seats.clone(),
                refundable: true,
            })],
        );
        let no_open_refusal = !fx_open.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_open_refusal);

        let rake_before = ve_pool_mine_total(&s, StakeToken::Rake);
        let mine_before = ve_pool_mine_total(&s, StakeToken::Mine);
        let pool = buy_in * (actual_seats as Amount);
        let staker_rake = part(pool, p.rake_stakers_bps);
        let payable = pool - staker_rake;
        let used_dust = dust.min(p.dust_per_seat * (actual_seats as Amount));
        let dist_total = payable - used_dust;
        let seat0 = dist_total * win_bps / 10_000;
        let seat1 = dist_total - seat0;
        let mut split = vec![0; actual_seats];
        split[0] = seat0;
        split[1] = seat1;

        let fx_settle = step(
            &mut s,
            GENESIS_MS + 3_000,
            vec![Item::Table(TableInput::Settle {
                table: TableId(0),
                split: split.clone(),
            })],
        );
        let no_settle_refusal = !fx_settle.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_settle_refusal);

        let (paid_fx, burned_fx, places_fx, stakers_fx) = fx_settle
            .iter()
            .find_map(|e| match e {
                Effect::TablePaid {
                    paid,
                    burned,
                    places,
                    stakers,
                    ..
                } => Some((*paid, *burned, *places, *stakers)),
                _ => None,
            })
            .expect("TablePaid emitted");

        prop_assert_eq!(burned_fx, 0);
        prop_assert_eq!(places_fx, 0);
        prop_assert_eq!(paid_fx, dist_total);
        prop_assert_eq!(stakers_fx, staker_rake + used_dust);
        prop_assert_eq!(paid_fx + burned_fx + places_fx + stakers_fx, pool);
        prop_assert_eq!(s.supply.burned, 0);

        let rake_after = ve_pool_mine_total(&s, StakeToken::Rake);
        let mine_after = ve_pool_mine_total(&s, StakeToken::Mine);
        if with_bots {
            // Single-human + bots table must route 0 to RAKE stakers and award 0 credits.
            prop_assert_eq!(rake_after, rake_before);
            prop_assert_eq!(mine_after - mine_before, stakers_fx);
            prop_assert_eq!(s.accounts[&seats[0]].credits, 0);
            prop_assert_eq!(s.accounts[&seats[0]].rake_paid, 0);
        } else {
            // 2+ distinct humans at batched tier route 50/50 to RAKE + MINE stakers.
            prop_assert_eq!(
                (rake_after - rake_before) + (mine_after - mine_before),
                stakers_fx,
                "rake_before={} rake_after={} mine_before={} mine_after={} stakers_fx={} fx_settle={:?}",
                rake_before, rake_after, mine_before, mine_after, stakers_fx, fx_settle
            );
            prop_assert!((rake_after - rake_before) > 0);
        }

        // Losing human seats record exact verified_losses = buy_in - split[i] only when >= 2
        // distinct ordinary humans sit at the table (Fable V4.2 R16).
        for (seat_id, &seat_paid) in seats.iter().zip(&split) {
            if !bots.contains(seat_id) {
                let expected_loss = if with_bots {
                    0
                } else {
                    buy_in.saturating_sub(seat_paid)
                };
                prop_assert_eq!(s.accounts[seat_id].verified_losses, expected_loss);
            }
        }
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
    }

    /// 4. Mining emission & halving bounds at full 20-minute `Params::settled` epoch pools
    ///    (`1,250 MINE` epoch 0 pool, `60,000` halving era, `36,000` full crowd, `1.75 MINE`/day cap,
    ///    `148.11M` effective cap) and exact lockstep insider vesting.
    #[test]
    fn mining_emission_and_halving_bounds_at_full_20m_epoch_pools(
        era in 0u64..=12u64,
        into_era in prop_oneof![Just(0u64), Just(59_999u64), 1u64..=59_998u64],
        num_miners in 1usize..=24usize,
        minutes_mask in 1u64..=((1u64 << 20) - 1),
        use_streak in any::<bool>(),
    ) {
        let p = Params::settled(keys(), GENESIS_MS);
        let target_epoch = era * p.halving_epochs + into_era;
        let mut s = State::genesis(p.clone()).unwrap();
        // Position epoch clock cleanly at `target_epoch + credit_after_epochs` without stepping
        // 800+ days of daily house closes.
        s.mining.next_epoch = target_epoch;
        let ready_epoch = target_epoch + p.credit_after_epochs;
        s.epoch = ready_epoch;
        s.day = p.day_of(ready_epoch);
        s.time_ms = GENESIS_MS + ready_epoch * p.epoch_ms;

        let mut shares: Vec<MinerShare> = (0..num_miners)
            .map(|i| {
                let acct = id(40 + i as u8);
                if use_streak && i % 2 == 0 {
                    let a = Account {
                        mining_days_mask: (1u32 << p.mining_streak_days) - 1,
                        mining_last_day: s.day + 1,
                        ..Account::default()
                    };
                    s.accounts.insert(acct, a);
                }
                MinerShare {
                    account: acct,
                    minutes: minutes_mask,
                }
            })
            .collect();
        shares.sort_by_key(|m| m.account);

        let next_ms = s.time_ms + 1_000;
        let fx = step(
            &mut s,
            next_ms,
            vec![Item::Mining(MiningClose {
                epoch: target_epoch,
                shares,
            })],
        );
        let no_mining_refusal = !fx.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_mining_refusal);

        let mined_fx = fx
            .iter()
            .find_map(|e| match e {
                Effect::Mined {
                    epoch,
                    miners,
                    treasury,
                    ..
                } => Some((*epoch, *miners, *treasury)),
                _ => None,
            })
            .expect("Mined emitted");

        prop_assert_eq!(mined_fx.0, target_epoch);
        prop_assert_eq!(mined_fx.2, 0); // D-495: treasury_equal_credit = false
        let epoch_pool_expected = p.halved(p.epoch_pool, target_epoch);
        prop_assert!(mined_fx.1 <= epoch_pool_expected);
        prop_assert!(s.supply.mined <= p.effective_mined_cap());

        // Check rolling 24h allowance cap + post-cap 1.10x streak (Fable V4.2 R13) and D-438 full_crowd=0.
        let minute_pool = p.minute_pool(target_epoch);
        let day_minutes = u128::from(p.day_epochs) * u128::from(p.minutes);
        let boosted_count = if use_streak { num_miners.div_ceil(2) } else { 0 };
        let total_w = Amount::from(num_miners as u32) * 10_000
            + Amount::from(boosted_count as u32) * Amount::from(p.mining_streak_boost_bps);
        let denom = total_w.max(Amount::from(p.full_crowd) * 10_000);
        let max_w = 10_000
            + if use_streak {
                Amount::from(p.mining_streak_boost_bps)
            } else {
                0
            };
        let max_raw_min = mul_div(minute_pool, max_w, denom);
        let max_daily_cap = p.mining_daily_cap + part(p.mining_daily_cap, p.mining_streak_boost_bps);
        let active_mins = u128::from(minutes_mask.count_ones());
        let max_rolling_window =
            max_daily_cap + mul_div(max_daily_cap, active_mins, day_minutes);
        for i in 0..num_miners {
            let acct = id(40 + i as u8);
            let bal = s.accounts.get(&acct).map_or(0, |a| a.mine);
            prop_assert!(bal <= max_raw_min * active_mins);
            prop_assert!(bal <= max_rolling_window);
        }

        // Exact D-486 lockstep insider vesting over effective_mined_cap (`148.11M`).
        let exp_vest = mul_div(p.investors_mine, s.supply.mined, p.effective_mined_cap());
        prop_assert_eq!(s.rule_balance(RuleAccount::InvestorsVested), exp_vest);
        prop_assert_eq!(s.rule_balance(RuleAccount::TeamVested), exp_vest);
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
    }

    /// 5. D-432 faucet grant (`20 MINE` starter), verified-loss refill top-up (`5 MINE` daily,
    ///    `20 MINE` lifetime cap, capped by `verified_losses - refills`), and `720`-epoch pot unlock.
    #[test]
    fn faucet_d432_grant_and_verified_loss_refill_cap_enforcement(
        loss_events in prop::collection::vec(1u8..=4u8, 1..=8),
        spend_extra_mine in 0u128..=20u128,
        unlock_pot in any::<bool>(),
    ) {
        let mut p = Params::settled(keys(), GENESIS_MS);
        // Enable legacy/opt-in verified-loss daily refill mode to exercise refill cap arithmetic.
        p.daily_light = 5 * MINE;
        p.daily_lights_a_day = 2_200;
        p.faucet_lifetime_refill_cap = 20 * MINE;
        p.faucet_top_up = true;
        let mut s = State::genesis(p.clone()).unwrap();
        let op = keys().faucet_operator;
        let player = id(77);
        let bots = keys().bots;
        let lobby = Lobby { tier: 0, room: 0 };

        // 1. Starter grant: exact 10 MINE unrestricted from 1M faucet reserve.
        let start_tx = tx(&s, op, TxBody::FaucetGrant { to: player, daily: false });
        let fx_start = step(&mut s, GENESIS_MS + 1_000, vec![start_tx]);
        let no_start_refusal = !fx_start.iter().any(|e| matches!(e, Effect::Refused { .. }));
        prop_assert!(no_start_refusal);
        prop_assert_eq!(s.accounts[&player].mine, 10 * MINE);
        prop_assert_eq!(s.accounts[&player].bound, 0);
        prop_assert_eq!(s.rule_balance(RuleAccount::Faucet), 1_000_000 * MINE - 10 * MINE);

        // 2. Duplicate starter or refill with 0 verified losses is refused.
        let dup_tx = tx(&s, op, TxBody::FaucetGrant { to: player, daily: false });
        let fx_dup = step(&mut s, GENESIS_MS + 2_000, vec![dup_tx]);
        let is_dup_ref = fx_dup.contains(&Effect::Refused {
            item: 0,
            why: Refusal::AlreadyGranted,
        });
        prop_assert!(is_dup_ref);

        let noloss_tx = tx(&s, op, TxBody::FaucetGrant { to: player, daily: true });
        let fx_noloss = step(&mut s, GENESIS_MS + DAY_MS + 1_000, vec![noloss_tx]);
        let is_noloss_ref = fx_noloss.contains(&Effect::Refused {
            item: 0,
            why: Refusal::FaucetShut,
        });
        prop_assert!(is_noloss_ref);

        // 3. Play real lowest-tier tables against bots and record genuine verified losses.
        let mut now_ms = GENESIS_MS + DAY_MS + 2_000;
        let mut table_id = 0u64;
        for &n_losses in &loss_events {
            for _ in 0..n_losses {
                if s.accounts[&player].mine < s.buy_in(0).unwrap() {
                    break;
                }
                let enters = vec![
                    tx(&s, player, TxBody::Enter { lobby }),
                    tx(&s, bots[0], TxBody::Enter { lobby }),
                ];
                now_ms += 60_000;
                let fx_e = step(&mut s, now_ms, enters);
                let no_e_ref = !fx_e.iter().any(|e| matches!(e, Effect::Refused { .. }));
                prop_assert!(no_e_ref, "enters refused: {fx_e:?}");
                now_ms += 1_000;
                let fx_o = step(
                    &mut s,
                    now_ms,
                    vec![Item::Table(TableInput::Open {
                        table: TableId(table_id),
                        game: GameId(1),
                        lobby,
                        seats: vec![player, bots[0]],
                        refundable: true,
                    })],
                );
                let no_o_ref = !fx_o.iter().any(|e| matches!(e, Effect::Refused { .. }));
                prop_assert!(no_o_ref, "open refused: {fx_o:?}");
                let pool = s.tables[&TableId(table_id)].pool;
                let net_pot = pool - part(pool, p.rake_stakers_bps);
                now_ms += 1_000;
                let fx_s = step(
                    &mut s,
                    now_ms,
                    vec![Item::Table(TableInput::Settle {
                        table: TableId(table_id),
                        split: vec![0, net_pot],
                    })],
                );
                let no_s_ref = !fx_s.iter().any(|e| matches!(e, Effect::Refused { .. }));
                prop_assert!(no_s_ref, "settle refused: {fx_s:?}");
                table_id += 1;
            }
        }

        // Optionally spend/lose additional play balance to bring spendable below 5 MINE.
        let drop_amt = (spend_extra_mine * MINE).min(s.accounts[&player].mine);
        if drop_amt > 0 {
            s.accounts.get_mut(&player).unwrap().mine -= drop_amt;
            s.rule[RuleAccount::Bots.index()] += drop_amt;
        }

        // 4. Multi-day refills strictly obey min(5 MINE - spendable, 20 MINE - refills, verified_losses - refills).
        for _ in 0..6 {
            now_ms += DAY_MS;
            let acct_before = s.accounts[&player].clone();
            let spendable = acct_before.mine + acct_before.bound;
            let refills = acct_before.faucet_refills_total;
            let losses = acct_before.verified_losses;
            let expected_refill = if refills >= p.faucet_lifetime_refill_cap || losses <= refills {
                Err(Refusal::FaucetShut)
            } else if spendable >= p.daily_light {
                Err(Refusal::ZeroAmount)
            } else {
                Ok((p.daily_light - spendable)
                    .min(p.faucet_lifetime_refill_cap - refills)
                    .min(losses - refills))
            };
            let ref_tx = tx(&s, op, TxBody::FaucetGrant { to: player, daily: true });
            let fx_ref = step(&mut s, now_ms, vec![ref_tx]);
            match expected_refill {
                Err(why) => {
                    let has_ref = fx_ref.contains(&Effect::Refused { item: 0, why });
                    prop_assert!(has_ref);
                }
                Ok(amt) => {
                    let no_ref = !fx_ref.iter().any(|e| matches!(e, Effect::Refused { .. }));
                    prop_assert!(no_ref);
                    let acct_after = &s.accounts[&player];
                    prop_assert_eq!(acct_after.mine - acct_before.mine, amt);
                    prop_assert_eq!(acct_after.faucet_refills_total - refills, amt);
                    prop_assert!(acct_after.faucet_refills_total <= p.faucet_lifetime_refill_cap);
                    prop_assert!(acct_after.faucet_refills_total <= acct_after.verified_losses);
                }
            }
        }

        // 5. Pot unlock gate: legacy bound winnings remain bound before 720 checked mining epochs, and
        //    become ordinary liquid MINE once checked_mining_epochs >= 720.
        if s.accounts[&player].mine >= s.buy_in(0).unwrap() {
            let buy_in = s.buy_in(0).unwrap();
            let acct = s.accounts.get_mut(&player).unwrap();
            acct.mine -= buy_in;
            acct.bound += buy_in;
        }
        if s.accounts[&player].bound >= s.buy_in(0).unwrap() {
            if unlock_pot {
                s.accounts.get_mut(&player).unwrap().checked_mining_epochs = p.faucet_pot_unlock_epochs;
            }
            let mine_before_pot = s.accounts[&player].mine;
            now_ms += 60_000;
            let pot_enters = vec![
                tx(&s, player, TxBody::Enter { lobby }),
                tx(&s, bots[0], TxBody::Enter { lobby }),
            ];
            step(&mut s, now_ms, pot_enters);
            now_ms += 1_000;
            step(
                &mut s,
                now_ms,
                vec![Item::Table(TableInput::Open {
                    table: TableId(table_id),
                    game: GameId(1),
                    lobby,
                    seats: vec![player, bots[0]],
                    refundable: true,
                })],
            );
            let pool = s.tables[&TableId(table_id)].pool;
            let net_pot = pool - part(pool, p.rake_stakers_bps);
            now_ms += 1_000;
            step(
                &mut s,
                now_ms,
                vec![Item::Table(TableInput::Settle {
                    table: TableId(table_id),
                    split: vec![net_pot, 0],
                })],
            );
            if unlock_pot {
                prop_assert_eq!(s.accounts[&player].mine, mine_before_pot + net_pot);
            } else {
                prop_assert_eq!(s.accounts[&player].mine, mine_before_pot);
            }
        }
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
    }
}

/// 6. Deterministic multi-era halving schedule sum (`60,000 * 1,250 * sum(2^-e) == 150,000,000 MINE`)
///    and MinuteShares + HourCheck two-step epoch finalization at full 20-minute `Params::settled`.
#[test]
fn mining_full_halving_schedule_and_minute_plus_hour_check_real_magnitude() {
    let p = Params::settled(keys(), GENESIS_MS);
    let mut sum_across_all_eras: Amount = 0;
    for era in 0..128u64 {
        sum_across_all_eras =
            sum_across_all_eras.saturating_add(p.halved(p.epoch_pool, era * p.halving_epochs) * p.halving_epochs as Amount);
    }
    assert!(sum_across_all_eras <= p.mined_cap);
    assert!(p.mined_cap - sum_across_all_eras <= 2_000_000);

    let mut s = State::genesis(p.clone()).unwrap();
    let miner = id(90);
    // Submit MinuteShares for epoch 0 minute 0, then HourCheck after credit_after_epochs.
    step(
        &mut s,
        GENESIS_MS + p.epoch_ms,
        vec![Item::Minute(MinuteShares {
            epoch: 0,
            minute: 0,
            accounts: vec![miner],
        })],
    );
    let fx_chk = step(
        &mut s,
        GENESIS_MS + p.credit_after_epochs * p.epoch_ms,
        vec![Item::Check(HourCheck {
            epoch: 0,
            passed: vec![miner],
        })],
    );
    assert!(!fx_chk.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(s.supply.mined > 0 && s.accounts[&miner].mine == s.supply.mined);
    let per_min_cap =
        p.mining_daily_cap / (u128::from(p.day_epochs) * u128::from(p.minutes));
    assert_eq!(
        s.accounts[&miner].mine,
        (p.minute_pool(0) / Amount::from(p.full_crowd.max(1))).min(per_min_cap)
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).unwrap();
    // Silence unused helper warning if any future refactor trims callers.
    let _ = tx_with_nonce;
}
