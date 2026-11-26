//! Integration and property tests for D-435 `07 MEME` Canonical Ticker English Auction ->
//! Locked `meme_curve.rs` Bonding Curve -> `Hybrid Design B` Graduation.

mod common;

use common::{faucet_operator, u, GENESIS_MS};
use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::graduation::{
    ask_commit_hash, GradStage, STANDARD_BUDGET, STANDARD_F_TRIGGER,
};
use mine_kernel::input::{BlockInputs, Item, Tx, TxBody};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::meme_curve::{
    fee_of_bps, min_next_bid, Curve, TickerKey, AUCTION_ANTI_SNIPE_EXTEND_MS,
    AUCTION_DURATION_MS, AUCTION_MIN_OPENING_BID, AUCTION_PROTOCOL_FEE_BPS, BASE_FEE_BPS,
    VIRTUAL_MEME,
};
use mine_kernel::params::PRICE_ONE;
use mine_kernel::spot::spot_price;
use mine_kernel::testkit::keys;
use mine_kernel::types::{business_ids, AccountId, RuleAccount, Side, SpotAsset, StakeToken};
use mine_kernel::{apply, Amount, Params, State, MINE};
use proptest::prelude::*;

const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [42u8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("block invariants must hold");
    *s = next;
    fx
}

fn step_tx(s: &mut State, time_ms: u64, signer: AccountId, body: TxBody) -> Vec<Effect> {
    let nonce = s.accounts.get(&signer).map_or(0, |a| a.nonce);
    step(
        s,
        time_ms,
        vec![Item::Tx(Tx {
            signer,
            nonce,
            body,
        })],
    )
}

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    assert!(s.rule_balance(RuleAccount::Investors) >= amount);
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

fn settled_state() -> State {
    let p = Params::settled(keys(), GENESIS_MS);
    let s = State::genesis(p).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants pass");
    s
}

#[test]
fn canonical_ticker_uniqueness_and_anti_snipe_refund_conservation() {
    let mut s = settled_state();
    let alice = u(1);
    let bob = u(2);
    let carol = u(3);
    let starter_only = u(4);

    fund_from_investors(&mut s, alice, 500 * MINE);
    fund_from_investors(&mut s, bob, 500 * MINE);
    fund_from_investors(&mut s, carol, 500 * MINE);

    // Give `starter_only` 10 bound starter MINE (0 ordinary MINE) via faucet.
    let fop = faucet_operator();
    s.params.faucet_opens_at = 0;
    let fx_grant = step_tx(
        &mut s,
        GENESIS_MS + 1_000,
        fop,
        TxBody::FaucetGrant {
            to: starter_only,
            daily: false,
        },
    );
    assert!(!fx_grant.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&starter_only].mine, 10 * MINE);
    {
        let acct = s.accounts.get_mut(&starter_only).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert_eq!(s.accounts[&starter_only].bound, 10 * MINE);
    assert_eq!(s.accounts[&starter_only].mine, 0);

    // Bound starter MINE cannot open an auction (`Refusal::Insufficient`).
    let fx_bound = step_tx(
        &mut s,
        GENESIS_MS + 2_000,
        starter_only,
        TxBody::MemeOpenAuction {
            ticker: "DOGE".into(),
            opening_bid_wei: AUCTION_MIN_OPENING_BID,
        },
    );
    assert!(fx_bound.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::Insufficient,
            ..
        }
    )));

    // Below min opening bid (< 5 MINE) and malformed tickers refuse (`BadParam`).
    for bad_ticker in ["", "A", "TOOLONG99", "DO-GE", "$DOGE"] {
        let t = s.time_ms + 1_000;
        let fx_bad = step_tx(
            &mut s,
            t,
            alice,
            TxBody::MemeOpenAuction {
                ticker: bad_ticker.into(),
                opening_bid_wei: AUCTION_MIN_OPENING_BID,
            },
        );
        assert!(fx_bad.iter().any(|e| matches!(
            e,
            Effect::Refused {
                why: Refusal::BadParam,
                ..
            }
        )));
    }
    let t = s.time_ms + 1_000;
    let fx_small = step_tx(
        &mut s,
        t,
        alice,
        TxBody::MemeOpenAuction {
            ticker: "DOGE".into(),
            opening_bid_wei: 4 * MINE,
        },
    );
    assert!(fx_small.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::BadParam,
            ..
        }
    )));

    // Alice opens canonical ticker `"doge"` -> normalized to `DOGE` with 100 MINE opening bid.
    let open_ms = s.time_ms + 1_000;
    let fx_open = step_tx(
        &mut s,
        open_ms,
        alice,
        TxBody::MemeOpenAuction {
            ticker: "doge".into(),
            opening_bid_wei: 100 * MINE,
        },
    );
    let doge = TickerKey::normalize("DOGE").unwrap();
    assert!(fx_open.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionOpened {
            ticker,
            opener,
            opening_bid,
            close_ms,
        } if *ticker == doge
            && *opener == alice
            && *opening_bid == 100 * MINE
            && *close_ms == open_ms + AUCTION_DURATION_MS
    )));
    assert_eq!(s.accounts[&alice].mine, 400 * MINE);

    // Duplicate ticker in any casing refuses with `Refusal::AlreadyExists`.
    let fx_dup = step_tx(
        &mut s,
        open_ms + 5_000,
        bob,
        TxBody::MemeOpenAuction {
            ticker: "DoGe".into(),
            opening_bid_wei: 200 * MINE,
        },
    );
    assert!(fx_dup.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::AlreadyExists,
            ..
        }
    )));

    // Under-step bid (< +5% = 105 MINE) refuses (`BadParam`).
    let fx_low_step = step_tx(
        &mut s,
        open_ms + 10_000,
        bob,
        TxBody::MemeBid {
            ticker: "DOGE".into(),
            bid_wei: 104 * MINE,
        },
    );
    assert!(fx_low_step.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::BadParam,
            ..
        }
    )));

    // Bob bids 105 MINE outside the final 60s -> NO anti-snipe extension; Alice refunded instantly.
    let fx_bid1 = step_tx(
        &mut s,
        open_ms + 100_000,
        bob,
        TxBody::MemeBid {
            ticker: "DOGE".into(),
            bid_wei: 105 * MINE,
        },
    );
    assert!(fx_bid1.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionBid {
            ticker,
            bidder,
            bid,
            refunded_bidder,
            refunded_amount,
            close_ms,
        } if *ticker == doge
            && *bidder == bob
            && *bid == 105 * MINE
            && *refunded_bidder == alice
            && *refunded_amount == 100 * MINE
            && *close_ms == open_ms + AUCTION_DURATION_MS
    )));
    assert_eq!(s.accounts[&alice].mine, 500 * MINE, "0 wei refund drift");
    assert_eq!(s.accounts[&bob].mine, 395 * MINE);

    // Carol snipes inside the final 60s (at close - 10s) -> extends close_ms by +60s and refunds Bob instantly.
    let snipe_t = open_ms + AUCTION_DURATION_MS - 10_000;
    let min_for_carol = min_next_bid(105 * MINE).unwrap();
    let fx_bid2 = step_tx(
        &mut s,
        snipe_t,
        carol,
        TxBody::MemeBid {
            ticker: "DOGE".into(),
            bid_wei: min_for_carol,
        },
    );
    let expected_close = open_ms + AUCTION_DURATION_MS + AUCTION_ANTI_SNIPE_EXTEND_MS;
    assert!(fx_bid2.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionBid {
            bidder,
            refunded_bidder,
            refunded_amount,
            close_ms,
            ..
        } if *bidder == carol
            && *refunded_bidder == bob
            && *refunded_amount == 105 * MINE
            && *close_ms == expected_close
    )));
    assert_eq!(s.accounts[&bob].mine, 500 * MINE, "0 wei refund drift");
    assert_eq!(s.meme_auctions[&doge].close_ms, expected_close);

    // Finalize before extended close refuses (`NotInWindow`).
    let fx_early = step_tx(
        &mut s,
        open_ms + AUCTION_DURATION_MS + 5_000,
        alice,
        TxBody::MemeFinalizeAuction {
            ticker: "DOGE".into(),
        },
    );
    assert!(fx_early.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NotInWindow,
            ..
        }
    )));

    // Permissionless finalize by Alice once `now >= expected_close`.
    let fx_fin = step_tx(
        &mut s,
        expected_close,
        alice,
        TxBody::MemeFinalizeAuction {
            ticker: "DOGE".into(),
        },
    );
    let expected_fee = fee_of_bps(min_for_carol, AUCTION_PROTOCOL_FEE_BPS).unwrap();
    let expected_reserve = min_for_carol - expected_fee;
    assert!(fx_fin.iter().any(|e| matches!(
        e,
        Effect::MemeAuctionFinalized {
            ticker,
            winner,
            winning_bid,
            protocol_fee,
            curve_reserve,
            opening_tokens,
        } if *ticker == doge
            && *winner == carol
            && *winning_bid == min_for_carol
            && *protocol_fee == expected_fee
            && *curve_reserve == expected_reserve
            && *opening_tokens > MINE
    )));
    assert!(!s.meme_auctions.contains_key(&doge));
    assert_eq!(s.meme_tickers[&doge].curve.mine_reserve, expected_reserve);

    // Duplicate ticker after finalization still refuses with `Refusal::AlreadyExists`.
    let fx_dup_after = step_tx(
        &mut s,
        expected_close + 1_000,
        alice,
        TxBody::MemeOpenAuction {
            ticker: "DOGE".into(),
            opening_bid_wei: 50 * MINE,
        },
    );
    assert!(fx_dup_after.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::AlreadyExists,
            ..
        }
    )));

    // Verify Hybrid Design B routing into BusinessId(6) (07 MEME): 50% veMINE / 40% grad_escrow / 10% veMEME.
    let grad = s.drop_graduations[&SpotAsset::MEME];
    assert_eq!(grad.cum_net_fees, expected_fee);
    let expected_escrow = expected_fee * 4_000 / 10_000;
    assert!(
        grad.grad_escrow_mine.abs_diff(expected_escrow) <= 1,
        "40% escrow split exact"
    );
    assert!(
        s.biz_accounts.contains_key(&(business_ids::MEME, carol)),
        "winner received 07 MEME earn-first participation units"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
}

#[test]
fn ongoing_curve_fees_drive_07_meme_full_graduation_with_zero_day0_drain() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.daily_fee_mint_cap_per_account = 0;
    let mut s = State::genesis(p).expect("settled genesis valid");
    check_state(&s).expect("genesis invariants pass");
    // Verify V4 Papertrade zero-bankroll genesis: EDGE = 0, PERP = 0, GraduationTreasury = 80M, zero Day-0 SPOT pools.
    assert_eq!(s.params.house.allocation, 0);
    assert_eq!(s.params.perp_house_mine, 0);
    assert_eq!(s.params.grad_treasury_mine, 80 * MILLION);
    assert_eq!(s.params.spot_genesis_pool_mine, 0);
    assert!(s.spot_pools.is_empty());

    // 12 distinct traders launch and trade canonical tickers, generating >= 10,000 MINE fees for 07 MEME.
    let traders: Vec<AccountId> = (10u8..22u8).map(u).collect();
    for &t in &traders {
        fund_from_investors(&mut s, t, 60_000 * MINE);
    }

    // Open & finalize 12 distinct canonical tickers at 6,000 MINE each -> R7 10% = 600 MINE fee each
    // (total 7,200 MINE auction fees) + 1% ongoing curve swaps (~3,000+ MINE fees) -> >= 10,000 MINE!
    let mut t_ms = GENESIS_MS + 1_000;
    for (idx, &trader) in traders.iter().enumerate() {
        let ticker = format!("MEME{idx}");
        step_tx(
            &mut s,
            t_ms,
            trader,
            TxBody::MemeOpenAuction {
                ticker: ticker.clone(),
                opening_bid_wei: 6_000 * MINE,
            },
        );
        t_ms += AUCTION_DURATION_MS;
        step_tx(&mut s, t_ms, trader, TxBody::MemeFinalizeAuction { ticker });
        t_ms += 1_000;
    }

    // Advance 62 days so Guard B's uniform 60-day earn-lock matures the 7,200 MINE auction-earned
    // 07 MEME units to eligible while still in EarnOnly (< 10,000 MINE trigger).
    let day_ms = s.params.day_epochs * s.params.epoch_ms;
    t_ms += 62 * day_ms;
    step(&mut s, t_ms, vec![]);
    assert_eq!(s.drop_graduations[&SpotAsset::MEME].stage, GradStage::EarnOnly);

    // Ongoing 1% curve trades across tickers to cross STANDARD_F_TRIGGER (10,000 MINE) and
    // trigger Phase 2 (`AuctionCommit`).
    for (idx, &trader) in traders.iter().enumerate() {
        let ticker = format!("MEME{idx}");
        let buy_amt = 25_000 * MINE;
        t_ms += 1_000;
        let fx = step_tx(
            &mut s,
            t_ms,
            trader,
            TxBody::MemeTickerSwap {
                ticker,
                side: Side::Buy,
                amount: buy_amt,
                min_out: MINE,
            },
        );
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::MemeTickerBatchCleared {
                fees,
                cleared: 1,
                unmet: 0,
                ..
            } if *fees == fee_of_bps(buy_amt, BASE_FEE_BPS).unwrap()
        )));
    }

    // 07 MEME should now be in `AuctionCommit` with `cum_net_fees >= STANDARD_F_TRIGGER` and `grad_escrow_mine == STANDARD_BUDGET`.
    let g = s.drop_graduations[&SpotAsset::MEME];
    assert!(g.cum_net_fees >= STANDARD_F_TRIGGER);
    assert_eq!(g.grad_escrow_mine, STANDARD_BUDGET);
    assert_eq!(g.stage, GradStage::AuctionCommit);

    // Verify `veMEME` staking works on earned `BusinessId(6)` MEME units before graduation!
    let staker = traders[0];
    let staker_elig = s.biz_accounts[&(business_ids::MEME, staker)].eligible;
    assert!(staker_elig > 20 * MINE);
    t_ms += 1_000;
    let fx_ve = step_tx(
        &mut s,
        t_ms,
        staker,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: 10 * MINE,
            months: 12,
            auto_extend: false,
        },
    );
    assert!(!fx_ve.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.ve_pools[&StakeToken::Meme].total_locked, 10 * MINE);

    // All 12 distinct earners commit sealed asks for 07 MEME graduation reverse auction.
    let ask_price = PRICE_ONE; // 1.0 MINE per MEME
    let mut reveals = Vec::new();
    for (idx, &who) in traders.iter().enumerate() {
        let qty = 500 * MINE;
        let salt = [idx as u8 + 1; 32];
        let hash = ask_commit_hash(s.params.genesis_ms, SpotAsset::MEME, who, ask_price, qty, salt);
        t_ms += 1_000;
        let fx_c = step_tx(
            &mut s,
            t_ms,
            who,
            TxBody::GradCommitAsk {
                asset: SpotAsset::MEME,
                commit_hash: hash,
                lock_qty: qty,
            },
        );
        assert!(!fx_c.iter().any(|e| matches!(e, Effect::Refused { .. })));
        reveals.push((who, qty, salt));
    }

    // Advance past commit window into reveal window.
    t_ms += (g.commit_epochs + 1) * s.params.epoch_ms;
    step(&mut s, t_ms, vec![]);
    assert_eq!(
        s.drop_graduations[&SpotAsset::MEME].stage,
        GradStage::AuctionReveal
    );

    for (who, qty, salt) in reveals {
        t_ms += 1_000;
        let fx_r = step_tx(
            &mut s,
            t_ms,
            who,
            TxBody::GradRevealAsk {
                asset: SpotAsset::MEME,
                ask_price,
                qty,
                salt,
            },
        );
        assert!(!fx_r.iter().any(|e| matches!(e, Effect::Refused { .. })));
    }

    // Advance past reveal window -> 07 MEME graduates into live `MEME/MINE` SpotPool!
    t_ms += (g.reveal_epochs + 1) * s.params.epoch_ms;
    step(&mut s, t_ms, vec![]);
    assert_eq!(
        s.drop_graduations[&SpotAsset::MEME].stage,
        GradStage::Graduated
    );
    assert!(s.spot_pools.contains_key(&SpotAsset::MEME));
    let pool = s.spot_pools[&SpotAsset::MEME];
    assert_eq!(
        spot_price(&pool),
        Some(ask_price),
        "P_spot(0) == P* with 0 drift"
    );
    assert_eq!(total_mine(&s), issued_mine(&s));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Real `1e22`..=`1e25` wei (`10k`..`10M MINE`) self-bid wash-pump property test:
    /// winning a canonical ticker auction via self-bidding across sybil wallets and dumping all
    /// minted opening tokens back into the curve ALWAYS has strictly negative MINE EV (`EV < 0`,
    /// losing >= 5.9% of the winning bid), with exact `0` wei supply conservation.
    #[test]
    fn real_magnitude_self_bid_wash_pump_always_negative_ev(
        open_mine_k in 10u128..=2_000u128,
        bumps in 0usize..=4usize,
        ticker_idx in 0u32..1_000u32,
    ) {
        let mut s = settled_state();
        let w1 = u(50);
        let w2 = u(51);
        // Fund attacker sybils at real 1e22..1e25 wei scale (up to 10M MINE each).
        fund_from_investors(&mut s, w1, 20 * MILLION);
        fund_from_investors(&mut s, w2, 20 * MILLION);
        let init_total = s.accounts[&w1].mine + s.accounts[&w2].mine;

        let ticker = format!("TK{ticker_idx}");
        let open_bid = open_mine_k * 1_000 * MINE; // 1e22..2e24 wei
        let mut t = GENESIS_MS + 1_000;
        step_tx(
            &mut s,
            t,
            w1,
            TxBody::MemeOpenAuction {
                ticker: ticker.clone(),
                opening_bid_wei: open_bid,
            },
        );

        let mut curr = open_bid;
        for b in 0..bumps {
            let next = min_next_bid(curr).unwrap();
            let bidder = if b % 2 == 0 { w2 } else { w1 };
            t += 10_000;
            step_tx(
                &mut s,
                t,
                bidder,
                TxBody::MemeBid {
                    ticker: ticker.clone(),
                    bid_wei: next,
                },
            );
            curr = next;
            // Exact refund conservation: sum of sybils' free MINE + escrowed high_bid == init_total.
            let tk = TickerKey::normalize(&ticker).unwrap();
            let combined = s.accounts[&w1].mine + s.accounts[&w2].mine + s.meme_auctions[&tk].high_bid;
            prop_assert_eq!(combined, init_total);
        }

        let tk = TickerKey::normalize(&ticker).unwrap();
        let close_ms = s.meme_auctions[&tk].close_ms;
        let winner = s.meme_auctions[&tk].high_bidder;
        t = close_ms;
        step_tx(&mut s, t, w1, TxBody::MemeFinalizeAuction { ticker: ticker.clone() });

        let minted = s.meme_ticker_holders[&(tk, winner)];
        prop_assert!((MINE..VIRTUAL_MEME).contains(&minted));

        // Immediately dump 100% of minted tokens back to the locked bonding curve.
        t += 1_000;
        step_tx(
            &mut s,
            t,
            winner,
            TxBody::MemeTickerSwap {
                ticker: ticker.clone(),
                side: Side::Sell,
                amount: minted,
                min_out: 1,
            },
        );

        let after_total = s.accounts[&w1].mine + s.accounts[&w2].mine;
        prop_assert!(after_total < init_total, "self-bid wash-pump must have strictly negative EV");
        let loss = init_total - after_total;
        // Fable V4.2 R7: 10% upfront auction fee + ~0.90% sell fee = >= 10.8% guaranteed loss.
        let min_expected_loss = curr * 1_080 / 10_000;
        prop_assert!(
            loss >= min_expected_loss,
            "loss {loss} < min_expected_loss {min_expected_loss} for winning bid {curr}"
        );
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
    }

    /// Real-magnitude `1e22`..=`1e25` wei `Curve::seed_opening` + `buy_flat` + `sell_flat`
    /// conservation and non-profitability check.
    #[test]
    fn real_magnitude_curve_math_no_overflow_and_negative_roundtrip(
        seed_mine_k in 10u128..=10_000u128,
        buy_mine_k in 1u128..=5_000u128,
    ) {
        let seed_reserve = seed_mine_k * 1_000 * MINE; // 1e22..1e25 wei
        let (c0, opening) = Curve::default().seed_opening(seed_reserve).unwrap();
        prop_assert_eq!(c0.mine_reserve, seed_reserve);
        prop_assert_eq!(c0.meme_supply, opening);
        prop_assert!(opening < VIRTUAL_MEME);

        let buy_amt = buy_mine_k * 1_000 * MINE; // 1e21..5e24 wei
        let buy = c0.buy_flat(buy_amt, BASE_FEE_BPS).unwrap();
        prop_assert_eq!(
            buy.after.mine_reserve - c0.mine_reserve + buy.product_fee + buy.mine_fee,
            buy.mine
        );
        let sell = buy.after.sell_flat(buy.meme, BASE_FEE_BPS).unwrap();
        prop_assert!(sell.mine < buy.mine, "curve round-trip must strictly lose to 1% fees");
        prop_assert_eq!(
            sell.after.mine_reserve + sell.mine + sell.product_fee + sell.mine_fee,
            buy.after.mine_reserve
        );
    }
}
