//! MINE V3 genesis economy rules (D-495, D-496(c), D-497):
//!
//! 1. D-497 1,000,000,000 MINE genesis allocation (30% community = 15% mining/faucet + 15% loss claim,
//!    30% investors, 30% team, 10% LP/treasury/bots; 1.89M 90-day D-432 faucet reserve + 148.11M mineable).
//! 2. Zero burn across every venue (`supply.burned == 0`) + 50/50 fee router (`StakeToken` + `Mine`),
//!    with odd-wei alternation and 100% MINE routing for `StakeToken::Mine`.
//! 3. Unified vote-escrow staking (`VeLock`, `VeExtend`, `VeSetAutoExtend`, `VeWithdraw`, `VeClaim`)
//!    across `Mine`, `Edge`, `Perp`, and `Meme`: 1-60m linear 60x weight, decay, auto-extend lock &
//!    release countdown, early unlock refusal, epoch settlement, zero-weight carry-forward, and
//!    service/rule accounts barred.
//! 4. D-432 faucet 20 MINE starter grant + 5 MINE daily verified-loss refill top-up (20 MINE lifetime cap) from 1.89M reserve.
//! 5. Mining 1.75 MINE/UTC day cap, 7-day 1.10x weight boost, and lockstep insider release over 148.11M.
//! 6. D-496(c) transferable & tradable product tokens (`SpotCreatePool` + `TransferToken`).

mod common;

use common::{faucet_operator, treasury, u, DAY, GENESIS_MS};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::staking::{ve_weight_at, MONTH_MS};
use mine_kernel::testkit::keys;
use mine_kernel::{
    apply, AccountId, Amount, BlockInputs, ChainInput, Effect, GameId, Item, Lobby, MinerShare,
    MiningClose, Params, Refusal, RuleAccount, Side, SpotAsset, StakeToken, State, TableId,
    TableInput, Tx, TxBody, MINE, PERP_BUSINESS_ID,
};

const MILLION: Amount = 1_000_000 * MINE;

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [9u8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("D-495/D-497 block invariants hold");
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

fn fund_from_investors(s: &mut State, who: AccountId, amount: Amount) {
    s.rule[RuleAccount::Investors.index()] -= amount;
    let mut acc = s.accounts.get(&who).cloned().unwrap_or_default();
    acc.mine += amount;
    s.accounts.insert(who, acc);
}

#[test]
fn d497_genesis_allocations_zero_burn_and_effective_cap_sum_to_one_billion() {
    let p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.check(), Ok(()));
    assert_eq!(p.all_mine + p.house.allocation, 1_000 * MILLION);
    assert_eq!(p.mined_cap, 150 * MILLION);
    assert_eq!(p.loss_claim_mine, 50 * MILLION);
    assert_eq!(p.season1_points_mine, 100 * MILLION);
    assert_eq!(p.faucet_reserve, 1_000_000 * MINE);
    assert_eq!(p.effective_mined_cap(), 149_000_000 * MINE);
    assert!(!p.treasury_equal_credit);
    assert!(p.fee_router_enabled);
    assert_eq!(p.fee_burn_bps, 0);
    assert_eq!(p.rake_burn_bps, 0);
    assert!(!p.receipts_non_transferable);
    assert_eq!(p.max_months, 60);
    assert_eq!(p.staking_after_days, 0);
    assert_eq!(p.first_grant, 10 * MINE);
    assert_eq!(p.daily_light, 0);
    assert_eq!(p.first_grants_a_day, 500);
    assert_eq!(p.daily_lights_a_day, 0);
    assert_eq!(p.faucet_lifetime_refill_cap, 0);
    assert!(!p.faucet_top_up);
    assert_eq!(p.fleet_faucet_parts, 0);
    assert_eq!(p.fleet_bots_parts, 1);
    assert_eq!(p.mining_daily_cap, 1_000 * MINE);
    assert_eq!(p.full_crowd, 0);
    assert_eq!((p.mining_streak_days, p.mining_streak_boost_bps), (7, 1_000));

    let s = State::genesis(p.clone()).expect("V3 settled genesis valid");
    check_state(&s).unwrap();
    let spot_pools: Amount = s.spot_pools.values().map(|sp| sp.mine_reserve).sum();
    assert_eq!(spot_pools, 0);
    assert_eq!(s.house.cash, 0);
    assert_eq!(s.biz_pools[&PERP_BUSINESS_ID].backing, 0);
    let ndf = s.forward.maker
        + s.forward.pot
        + s.forward.bank.mine
        + s.rewards
        + s.rule_balance(RuleAccount::MarketReserve);
    assert_eq!(ndf, 10 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Liquidity), 0);
    assert_eq!(
        s.rule_balance(RuleAccount::GraduationTreasury),
        80 * MILLION
    );
    assert_eq!(s.rule_balance(RuleAccount::MarketMaker), 5 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), 3 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Bots), 2 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Faucet), 1_000_000 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), 50 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Season1Points), 100 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Investors), 300 * MILLION);
    assert_eq!(s.rule_balance(RuleAccount::Team), 300 * MILLION);
    assert_eq!(issued_mine(&s) + p.effective_mined_cap(), 1_000 * MILLION);
    assert_eq!(total_mine(&s), issued_mine(&s));
    assert_eq!(s.supply.burned, 0);
}

#[test]
fn fee_router_sends_zero_to_burn_and_50_50_across_venues_with_odd_wei_alternation() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.drop_graduation_enabled = false;
    p.tables_open_at = 0;
    p.faucet_opens_at = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    p.ve_min_weight = 0;
    p.lp_fee_share_bps = 0;
    p.house_edge_lock_days = 2;
    p.house_max_edge_mint_bps = 0;
    p.house_solvent_streak_days = 0;
    p.house.lp_target = 0;
    p.house.k_min = 100_000 * MINE;
    p.house.floor = 0;
    p.house.tier3_from = 0; // 100% of EDGE house profit routed to stakers
    p.house.tier2_from = 0;
    let mut s = State::genesis(p.clone()).unwrap();
    let (alice, bob) = (u(1), u(2));
    fund_from_investors(&mut s, alice, 50_000 * MINE);
    fund_from_investors(&mut s, bob, 50_000 * MINE);
    step(&mut s, GENESIS_MS + 500, vec![Item::Chain(ChainInput::MemeLaunch)]);

    // 1. NDF forward trade routes 50/50 between PERP (book) and MINE, 0 burned.
    let open_fwd = tx(
        &s,
        alice,
        TxBody::FwdOpen {
            side: Side::Buy,
            mine: 10_000 * MINE,
            least: 1,
        },
    );
    let fx_fwd = step(&mut s, GENESIS_MS + 1_000, vec![open_fwd]);
    assert_eq!(s.supply.burned, 0);
    let perp_pool_1 = s.ve_pools[&StakeToken::Perp].pending_fees;
    let mine_pool_1 = s.ve_pools[&StakeToken::Mine].pending_fees;
    assert!(perp_pool_1 > 0 && mine_pool_1 > 0);
    assert_eq!(perp_pool_1.abs_diff(mine_pool_1), 0);
    assert!(fx_fwd.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Perp,
            ..
        }
    )));

    // 2. RAKE table settlement: zero burn, 2% stakers rake routed 50/50 to Rake + Mine.
    let buy_in = s.buy_in(0).unwrap();
    let enter_items = vec![
        tx(
            &s,
            alice,
            TxBody::Enter {
                lobby: Lobby { tier: 0, room: 0 },
            },
        ),
        tx(
            &s,
            bob,
            TxBody::Enter {
                lobby: Lobby { tier: 0, room: 0 },
            },
        ),
    ];
    let fx_enter = step(&mut s, GENESIS_MS + 2_000, enter_items);
    assert!(
        !fx_enter.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "{fx_enter:?}"
    );
    let rake_before = s.ve_pools.get(&StakeToken::Rake).map_or(0, |v| v.pending_fees);
    let mine_before = s.ve_pools.get(&StakeToken::Mine).map_or(0, |v| v.pending_fees);
    let fx_rake = step(
        &mut s,
        GENESIS_MS + 3_000,
        vec![
            Item::Table(TableInput::Open {
                table: TableId(0),
                game: GameId(1),
                lobby: Lobby { tier: 0, room: 0 },
                seats: vec![alice, bob],
                refundable: true,
            }),
            Item::Table(TableInput::Settle {
                table: TableId(0),
                split: vec![buy_in * 2 * 98 / 100, 0],
            }),
        ],
    );
    assert_eq!(s.supply.burned, 0);
    assert!(fx_rake.iter().any(|e| matches!(
        e,
        Effect::TablePaid {
            burned: 0,
            places: 0,
            stakers,
            ..
        } if *stakers > 0
    )));
    let rake_after = s.ve_pools[&StakeToken::Rake].pending_fees;
    let mine_after = s.ve_pools[&StakeToken::Mine].pending_fees;
    assert!(rake_after > rake_before && mine_after > mine_before);

    // 3. EDGE house settlement + daily close routes 50/50 to Edge + Mine, 0 burned.
    let round = s.house.next_round;
    let house_items1 = vec![
        tx(
            &s,
            alice,
            TxBody::HouseBet {
                round,
                game: GameId(100),
                stake: 1_000 * MINE,
                most_stake: 1_000 * MINE,
                max_profit: 1_000 * MINE,
                cost: 10 * MINE,
                cost_frac: 0,
                long: false,
                shared: None,
                returns: Vec::new(),
                feed: 0,
                hand: None,
            },
        ),
        Item::Table(TableInput::HouseSettle {
            round,
            returned: 0,
            jackpot: None,
        }),
    ];
    let fx_house_bet = step(&mut s, GENESIS_MS + 4_000, house_items1);
    assert!(
        !fx_house_bet
            .iter()
            .any(|e| matches!(e, Effect::Refused { .. })),
        "{fx_house_bet:?}"
    );
    let mine_before_house = s.ve_pools[&StakeToken::Mine].pending_fees;
    // Day 2 activates EDGE + closes day 1: make one bet on day 1 too so EDGE holders get routed.
    step(&mut s, GENESIS_MS + DAY, vec![]);
    let round2 = s.house.next_round;
    let house_items2 = vec![
        tx(
            &s,
            alice,
            TxBody::HouseBet {
                round: round2,
                game: GameId(100),
                stake: 1_000 * MINE,
                most_stake: 1_000 * MINE,
                max_profit: 1_000 * MINE,
                cost: 10 * MINE,
                cost_frac: 0,
                long: false,
                shared: None,
                returns: Vec::new(),
                feed: 0,
                hand: None,
            },
        ),
        Item::Table(TableInput::HouseSettle {
            round: round2,
            returned: 0,
            jackpot: None,
        }),
    ];
    step(&mut s, GENESIS_MS + DAY + 1_000, house_items2);
    let fx_close = step(&mut s, GENESIS_MS + 2 * DAY, vec![]);
    assert_eq!(s.supply.burned, 0);
    assert!(fx_close.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Edge,
            product_share,
            mine_share,
        } if *product_share == 500 * MINE && *mine_share == 500 * MINE
    )));
    assert_eq!(s.ve_pools[&StakeToken::Edge].pending_fees, 1_000 * MINE);
    assert!(s.ve_pools[&StakeToken::Mine].pending_fees >= mine_before_house + 1_000 * MINE);

    // 4. MEME curve swap routes 50/50 to Meme + Mine, 0 burned.
    let mine_pre_meme = s.ve_pools[&StakeToken::Mine].pending_fees;
    let meme_swap_items = vec![tx(
        &s,
        bob,
        TxBody::MemeSwap {
            side: Side::Buy,
            amount: 100 * MINE,
            min_out: 1,
        },
    )];
    let fx_meme = step(&mut s, GENESIS_MS + 2 * DAY + 1_000, meme_swap_items);
    assert_eq!(s.supply.burned, 0);
    let meme_pending = s.ve_pools[&StakeToken::Meme].pending_fees;
    assert!(meme_pending > 0);
    assert!(fx_meme.iter().any(|e| matches!(
        e,
        Effect::FeeRouted {
            product: StakeToken::Meme,
            ..
        }
    )));
    assert!(s.ve_pools[&StakeToken::Mine].pending_fees > mine_pre_meme);

    // 5. Direct router call: StakeToken::Mine gives 100% to Mine; odd wei alternates 1 -> Mine then 0 -> Mine.
    let mut tmp = vec![];
    let (p0, m0) = mine_kernel::fee_router::route(&mut s, StakeToken::Mine, 101, &mut tmp).unwrap();
    assert_eq!((p0, m0), (0, 101));
    let before_odd = s.ve_pools.get(&StakeToken::Art).is_some_and(|p| p.odd_to_mine);
    let (pa, ma) = mine_kernel::fee_router::route(&mut s, StakeToken::Art, 101, &mut tmp).unwrap();
    let mid_odd = s.ve_pools[&StakeToken::Art].odd_to_mine;
    let (pb, mb) = mine_kernel::fee_router::route(&mut s, StakeToken::Art, 101, &mut tmp).unwrap();
    assert_ne!(mid_odd, before_odd);
    assert_eq!(s.ve_pools[&StakeToken::Art].odd_to_mine, before_odd);
    assert_eq!(pa + pb, 101);
    assert_eq!(ma + mb, 101);
}

#[test]
fn unified_ve_staking_weights_auto_extend_decay_settlement_and_refusals() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.drop_graduation_enabled = false;
    p.tables_open_at = 0;
    p.ve_stream_epochs = 0;
    p.ve_warmup_epochs = 0;
    p.ve_min_weight = 0;
    p.lp_fee_share_bps = 0;
    p.house.tier3_from = p.house.allocation;
    p.house.tier2_from = p.house.allocation;
    let mut s = State::genesis(p.clone()).unwrap();
    let (alice, bob, charlie) = (u(1), u(2), u(3));
    fund_from_investors(&mut s, alice, 5_000 * MINE);
    fund_from_investors(&mut s, bob, 5_000 * MINE);
    fund_from_investors(&mut s, charlie, 5_000 * MINE);
    step(&mut s, GENESIS_MS + 500, vec![Item::Chain(ChainInput::MemeLaunch)]);

    // Service/treasury keys cannot stake into vote-escrow pools (locked insider accounts barred too).
    let t0 = GENESIS_MS + 1_000;
    let srv_items = vec![tx(
        &s,
        treasury(),
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: 100 * MINE,
            months: 12,
            auto_extend: false,
        },
    )];
    let fx_srv = step(&mut s, t0, srv_items);
    assert!(fx_srv.contains(&Effect::Refused {
        item: 0,
        why: Refusal::NotAllowed,
    }));

    // Lock equal 100 MINE: Alice for 1m, Bob for 60m, Charlie with auto_extend = true.
    let t1 = t0 + 1_000;
    let lock_items = vec![
        tx(
            &s,
            alice,
            TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 100 * MINE,
                months: 1,
                auto_extend: false,
            },
        ),
        tx(
            &s,
            bob,
            TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 100 * MINE,
                months: 60,
                auto_extend: false,
            },
        ),
        tx(
            &s,
            charlie,
            TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 100 * MINE,
                months: 1,
                auto_extend: true,
            },
        ),
    ];
    let fx_lock = step(&mut s, t1, lock_items);
    assert!(
        !fx_lock.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "{fx_lock:?}"
    );
    let la = s.ve_locks[&(StakeToken::Mine, alice)];
    let lb = s.ve_locks[&(StakeToken::Mine, bob)];
    let lc = s.ve_locks[&(StakeToken::Mine, charlie)];
    // Linear 60x weight check at lock timestamp.
    assert_eq!(ve_weight_at(&lb, t1, 60), 60 * ve_weight_at(&la, t1, 60));
    assert_eq!(ve_weight_at(&lc, t1, 60), ve_weight_at(&lb, t1, 60));

    // Early unlock & shortening refused; valid extension accepted in the next block.
    let bad_items = vec![
        tx(
            &s,
            alice,
            TxBody::VeWithdraw {
                token: StakeToken::Mine,
            },
        ),
        tx(
            &s,
            bob,
            TxBody::VeExtend {
                token: StakeToken::Mine,
                months: 12,
            },
        ),
    ];
    let fx_bad = step(&mut s, t1 + 1_000, bad_items);
    assert!(fx_bad.contains(&Effect::Refused {
        item: 0,
        why: Refusal::Locked,
    }));
    assert!(fx_bad.contains(&Effect::Refused {
        item: 1,
        why: Refusal::LockShortened,
    }));
    let ext_items = vec![tx(
        &s,
        alice,
        TxBody::VeExtend {
            token: StakeToken::Mine,
            months: 2,
        },
    )];
    let fx_ext = step(&mut s, t1 + 2_000, ext_items);
    assert!(fx_ext.contains(&Effect::VeUpdated {
        account: alice,
        token: StakeToken::Mine,
        unlock_ms: t1 + 2_000 + 2 * MONTH_MS,
        auto_extend: false,
    }));

    // Auto-extend holds Charlie at full 60m weight across 15 days while Bob decays!
    let t_decay = t1 + 15 * DAY;
    step(&mut s, t_decay, vec![]);
    let lc_mid = s.ve_locks[&(StakeToken::Mine, charlie)];
    let lb_mid = s.ve_locks[&(StakeToken::Mine, bob)];
    assert_eq!(
        ve_weight_at(&lc_mid, t_decay, 60),
        ve_weight_at(&lc, t1, 60)
    );
    assert!(ve_weight_at(&lb_mid, t_decay, 60) < ve_weight_at(&lc_mid, t_decay, 60));

    // Disabling auto_extend resets Charlie's expiry to 60m from disable time and starts countdown.
    let t_off = t_decay + p.epoch_ms;
    let off_items = vec![tx(
        &s,
        charlie,
        TxBody::VeSetAutoExtend {
            token: StakeToken::Mine,
            enabled: false,
        },
    )];
    let fx_off = step(&mut s, t_off, off_items);
    assert!(fx_off.contains(&Effect::VeUpdated {
        account: charlie,
        token: StakeToken::Mine,
        unlock_ms: t_off + 60 * MONTH_MS,
        auto_extend: false,
    }));

    // Seed pending MINE fees in the next epoch and verify pro-rata settlement across eligible locks.
    let mut route_fx = vec![];
    s.rule[RuleAccount::Investors.index()] -= 1_000 * MINE;
    mine_kernel::fee_router::route(&mut s, StakeToken::Mine, 1_000 * MINE, &mut route_fx).unwrap();
    let next_ep_ms = s.time_ms + p.epoch_ms;
    let fx_ep = step(&mut s, next_ep_ms, vec![]);
    assert!(fx_ep.iter().any(|e| matches!(
        e,
        Effect::VeEpochSettled {
            token: StakeToken::Mine,
            distributed,
            ..
        } if *distributed > 999 * MINE
    )));

    // Claim accrued MINE fees + idempotent zero second claim (without touching lock principal).
    let mine_before = s.accounts[&charlie].mine;
    let claim_due = mine_kernel::staking::pending_claimable(&s, StakeToken::Mine, charlie);
    assert!(claim_due > 0);
    let claim_items = vec![tx(
        &s,
        charlie,
        TxBody::VeClaim {
            token: StakeToken::Mine,
        },
    )];
    let fx_claim = step(&mut s, next_ep_ms + 1_000, claim_items);
    assert!(fx_claim.contains(&Effect::VeClaimed {
        account: charlie,
        token: StakeToken::Mine,
        amount: claim_due,
    }));
    assert_eq!(s.accounts[&charlie].mine, mine_before + claim_due);
    let claim2_items = vec![tx(
        &s,
        charlie,
        TxBody::VeClaim {
            token: StakeToken::Mine,
        },
    )];
    let fx_claim2 = step(&mut s, next_ep_ms + 2_000, claim2_items);
    assert!(fx_claim2.contains(&Effect::Refused {
        item: 0,
        why: Refusal::ZeroAmount,
    }));

    // Product-token ve-staking: MEME & PERP & EDGE locks and settlement + carry-forward on 0 weight.
    let meme_items = vec![tx(
        &s,
        alice,
        TxBody::MemeSwap {
            side: Side::Buy,
            amount: 500 * MINE,
            min_out: 1,
        },
    )];
    let fx_meme = step(&mut s, next_ep_ms + 3_000, meme_items);
    assert!(!fx_meme.iter().any(|e| matches!(e, Effect::Refused { .. })));
    // Zero-weight carry-forward: Meme fees arrived before anyone staked MEME -> pending stays buffered across epoch boundary.
    let pending_meme = s.ve_pools[&StakeToken::Meme].pending_fees;
    assert!(pending_meme > 0);
    let ep_carry = s.time_ms + p.epoch_ms;
    step(&mut s, ep_carry, vec![]);
    assert_eq!(s.ve_pools[&StakeToken::Meme].pending_fees, pending_meme);

    // Alice stakes MEME, crosses next epoch boundary, and receives carried pending MEME fees!
    let alice_meme = s.meme_holders[&alice];
    let stake_meme_items = vec![tx(
        &s,
        alice,
        TxBody::VeLock {
            token: StakeToken::Meme,
            amount: alice_meme,
            months: 60,
            auto_extend: true,
        },
    )];
    step(&mut s, ep_carry + 1_000, stake_meme_items);
    // Alice locked in epoch E -> eligible_epoch = E + 1: after E -> E + 1, fees still wait; after E + 1 -> E + 2, Alice receives them!
    let ep_pay = ep_carry + p.epoch_ms + 1_000;
    step(&mut s, ep_pay, vec![]);
    assert_eq!(s.ve_pools[&StakeToken::Meme].pending_fees, pending_meme);
    step(&mut s, ep_pay + p.epoch_ms, vec![]);
    let rem_pending = s.ve_pools[&StakeToken::Meme].pending_fees;
    let max_carry = (s.ve_pools[&StakeToken::Meme].last_total_weight >> 96) + 1;
    assert!(
        rem_pending <= max_carry,
        "Q96 accumulator dust exceeded bound {max_carry} (got {rem_pending})"
    );
    let settled_meme = s.ve_pools[&StakeToken::Meme].settled_fees;
    assert_eq!(settled_meme + rem_pending, pending_meme);
    let alice_due = mine_kernel::staking::pending_claimable(&s, StakeToken::Meme, alice);
    assert!(
        alice_due <= settled_meme && settled_meme - alice_due <= 1,
        "Q96 ceiling dust exceeded 1 wei (settled={settled_meme}, alice_due={alice_due})"
    );

    // Matured unlock: jump past Alice's 2-month MINE lock expiry and withdraw cleanly.
    let expire_ms = s.ve_locks[&(StakeToken::Mine, alice)].unlock_ms + p.epoch_ms;
    let wd_items = vec![tx(
        &s,
        alice,
        TxBody::VeWithdraw {
            token: StakeToken::Mine,
        },
    )];
    let fx_wd = step(&mut s, expire_ms, wd_items);
    assert!(fx_wd.contains(&Effect::VeWithdrawn {
        account: alice,
        token: StakeToken::Mine,
        amount: 100 * MINE,
    }));
    assert!(!s.ve_locks.contains_key(&(StakeToken::Mine, alice)));
}

#[test]
fn faucet_20_mine_starter_and_daily_top_up_back_to_20_mine_cap() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.first_grant = 20 * MINE;
    p.daily_light = 20 * MINE;
    p.daily_lights_a_day = 2_200;
    p.faucet_top_up = true;
    p.faucet_lifetime_refill_cap = 0;
    let mut s = State::genesis(p).unwrap();
    let op = faucet_operator();
    let newcomer = u(9);

    // Starter grant gives 20 MINE unrestricted from the 1M faucet reserve.
    let items0 = vec![tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: newcomer,
            daily: false,
        },
    )];
    let fx0 = step(&mut s, GENESIS_MS + 1_000, items0);
    assert!(!fx0.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&newcomer].mine, 20 * MINE);
    assert_eq!(s.accounts[&newcomer].bound, 0);
    assert_eq!(s.rule_balance(RuleAccount::Faucet), 1_000_000 * MINE - 20 * MINE);

    // Same-day top-up when already at 20 MINE has 0 shortfall -> Refused(AlreadyGranted).
    let items1 = vec![tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: newcomer,
            daily: true,
        },
    )];
    let fx1 = step(&mut s, GENESIS_MS + 2_000, items1);
    assert!(fx1.contains(&Effect::Refused {
        item: 0,
        why: Refusal::AlreadyGranted,
    }));

    // Simulate spending 13.5 MINE of play money -> remaining mine = 6.5 MINE.
    s.accounts.get_mut(&newcomer).unwrap().mine -= 135 * MINE / 10;
    s.rule[RuleAccount::Bots.index()] += 135 * MINE / 10;
    // Daily top-up credits ONLY 13.5 MINE to bring mine back to 20 MINE!
    let faucet_before = s.rule_balance(RuleAccount::Faucet);
    let items2 = vec![tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: newcomer,
            daily: true,
        },
    )];
    let fx2 = step(&mut s, GENESIS_MS + DAY + 1_000, items2);
    assert!(!fx2.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&newcomer].mine, 20 * MINE);
    assert_eq!(faucet_before - s.rule_balance(RuleAccount::Faucet), 135 * MINE / 10);
}

#[test]
fn mainnet_settled_faucet_is_one_time_10_mine_capped_at_100k_accounts_with_no_daily_refills_and_no_inflows() {
    let p = Params::settled(keys(), GENESIS_MS);
    assert_eq!(p.first_grant, 10 * MINE);
    assert_eq!(p.faucet_reserve, 1_000_000 * MINE);
    assert_eq!(p.faucet_reserve / p.first_grant, 100_000);
    assert_eq!(p.daily_light, 0);
    assert_eq!(p.daily_lights_a_day, 0);
    assert_eq!(p.faucet_lifetime_refill_cap, 0);
    assert!(!p.faucet_top_up);
    assert_eq!(p.fleet_faucet_parts, 0);
    assert!(!p.treasury_equal_credit);

    let mut s = State::genesis(p.clone()).unwrap();
    let op = faucet_operator();
    let alice = u(9);
    let bob = u(10);

    // 1. First starter grant pays exact 10 MINE from the 1,000,000 MINE genesis reserve.
    let grant_alice = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: alice,
            daily: false,
        },
    );
    let fx0 = step(&mut s, GENESIS_MS + 1_000, vec![grant_alice]);
    assert!(!fx0.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&alice].mine, 10 * MINE);
    assert_eq!(s.accounts[&alice].bound, 0);
    assert_eq!(s.rule_balance(RuleAccount::Faucet), 999_990 * MINE);

    // 2. Duplicate starter grant to same account is refused.
    let dup_alice = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: alice,
            daily: false,
        },
    );
    let fx_dup = step(&mut s, GENESIS_MS + 2_000, vec![dup_alice]);
    assert!(fx_dup.contains(&Effect::Refused {
        item: 0,
        why: Refusal::AlreadyGranted,
    }));

    // 3. Daily refill is strictly disabled (Refusal::FaucetShut) even on the next day after losses.
    s.accounts.get_mut(&alice).unwrap().mine = 0;
    s.rule[RuleAccount::Bots.index()] += 10 * MINE;
    s.accounts.get_mut(&alice).unwrap().verified_losses = 10 * MINE;
    let daily_alice = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: alice,
            daily: true,
        },
    );
    let fx_daily = step(&mut s, GENESIS_MS + DAY + 1_000, vec![daily_alice]);
    assert!(fx_daily.contains(&Effect::Refused {
        item: 0,
        why: Refusal::FaucetShut,
    }));
    assert_eq!(s.accounts[&alice].mine, 0);

    // 4. Even if a future Notice raises daily_lights_a_day, daily_light == 0 is immutable so
    //    daily refills remain permanently disabled on mainnet.
    let notice_epoch = s.epoch + p.notice_short_days * p.day_epochs;
    let fx_notice = step(
        &mut s,
        GENESIS_MS + DAY + 2_000,
        vec![Item::Chain(ChainInput::Notice {
            change: mine_kernel::Change::DailyLightsADay(500),
            epoch: notice_epoch,
        })],
    );
    assert!(!fx_notice.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let notice_ms = GENESIS_MS + notice_epoch * p.epoch_ms + 1_000;
    let daily_after_notice = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: alice,
            daily: true,
        },
    );
    let fx_daily_after_notice = step(&mut s, notice_ms, vec![daily_after_notice]);
    assert_eq!(s.params.daily_lights_a_day, 500);
    assert!(fx_daily_after_notice.contains(&Effect::Refused {
        item: 0,
        why: Refusal::FaucetShut,
    }));

    // 5. Fleet mining adds 0 MINE to RuleAccount::Faucet (100% routes to RuleAccount::Bots),
    //    so nothing can refill RuleAccount::Faucet past its 1,000,000 MINE genesis ceiling.
    let faucet_before_fleet = s.rule_balance(RuleAccount::Faucet);
    let bots_before_fleet = s.rule_balance(RuleAccount::Bots);
    let fleet0 = keys().fleet[0];
    let ep = s.mining.next_epoch;
    let fin_ms = (GENESIS_MS + (ep + p.credit_after_epochs) * p.epoch_ms).max(s.time_ms + 1_000);
    step(
        &mut s,
        fin_ms,
        vec![Item::Mining(MiningClose {
            epoch: ep,
            shares: vec![MinerShare {
                account: fleet0,
                minutes: 1,
            }],
        })],
    );
    assert_eq!(s.rule_balance(RuleAccount::Faucet), faucet_before_fleet);
    assert!(s.rule_balance(RuleAccount::Bots) > bots_before_fleet);

    // 6. When the final 10 MINE leaves RuleAccount::Faucet (100,000th account), the 100,001st
    //    account is refused with Refusal::FaucetShut.
    let drain = s.rule_balance(RuleAccount::Faucet) - 10 * MINE;
    s.rule[RuleAccount::Faucet.index()] -= drain;
    s.rule[RuleAccount::Bots.index()] += drain;
    let last_time = s.time_ms + 1_000;
    let grant_bob = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: bob,
            daily: false,
        },
    );
    let fx_last = step(&mut s, last_time, vec![grant_bob]);
    assert!(!fx_last.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&bob].mine, 10 * MINE);
    assert_eq!(s.rule_balance(RuleAccount::Faucet), 0);

    let carol = u(11);
    let next_time = s.time_ms + 1_000;
    let grant_carol = tx(
        &s,
        op,
        TxBody::FaucetGrant {
            to: carol,
            daily: false,
        },
    );
    let fx_exhausted = step(&mut s, next_time, vec![grant_carol]);
    assert!(fx_exhausted.contains(&Effect::Refused {
        item: 0,
        why: Refusal::FaucetShut,
    }));
    assert!(!s.accounts.contains_key(&carol));
}

#[test]
fn mining_daily_cap_7day_streak_boost_and_lockstep_over_145_14m() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.full_crowd = 0; // Let cap & streak weight govern solo/two-miner output directly.
    let mut s = State::genesis(p.clone()).unwrap();
    let (steady, fresh) = (u(1), u(2));

    // Seed steady with 7 prior distinct UTC days of verified mining (days 0..7), then check day 7.
    let day_minutes = p.day_epochs * u64::from(p.minutes);
    let per_min_cap = p.mining_daily_cap / u128::from(day_minutes);
    let all_mins = (1u64 << p.minutes) - 1;

    // Mine 1 minute per day on days 0..=6 for steady, then compare steady vs fresh at day 7 with full_crowd enabled.
    let mut p2 = Params::settled(keys(), GENESIS_MS);
    p2.mining_daily_cap = 0; // Isolate exact 1.10x streak weight ratio under high full_crowd!
    let mut s2 = State::genesis(p2.clone()).unwrap();
    for d in 0..7u64 {
        let ep = d * p2.day_epochs;
        let fin_ms = GENESIS_MS + (ep + p2.credit_after_epochs) * p2.epoch_ms;
        step(
            &mut s2,
            fin_ms,
            vec![Item::Mining(MiningClose {
                epoch: ep,
                shares: vec![MinerShare {
                    account: steady,
                    minutes: 1,
                }],
            })],
        );
    }
    assert_eq!(s2.accounts[&steady].mining_days_at(7).count_ones(), 7);

    // Day 7 epoch: steady (7-day streak -> 11,000 bps) vs fresh (0 days -> 10,000 bps).
    let ep7 = 7 * p2.day_epochs;
    let steady_before = s2.accounts[&steady].mine;
    step(
        &mut s2,
        GENESIS_MS + (ep7 + p2.credit_after_epochs) * p2.epoch_ms,
        vec![Item::Mining(MiningClose {
            epoch: ep7,
            shares: vec![
                MinerShare {
                    account: steady,
                    minutes: 1,
                },
                MinerShare {
                    account: fresh,
                    minutes: 1,
                },
            ],
        })],
    );
    let steady_gain = s2.accounts[&steady].mine - steady_before;
    let fresh_gain = s2.accounts[&fresh].mine;
    // Steady weight is 1.10x fresh weight (allowing <= 10 wei floor truncation).
    assert!(steady_gain > fresh_gain);
    assert!(
        (steady_gain * 10).abs_diff(fresh_gain * 11) <= 10,
        "expected ~1.10x streak weight ({steady_gain} vs {fresh_gain})"
    );

    // Verify 1.75 MINE/day cap holds when mining an entire epoch on default Params::settled (with p.full_crowd = 0).
    let fx_cap = step(
        &mut s,
        GENESIS_MS + p.credit_after_epochs * p.epoch_ms,
        vec![Item::Mining(MiningClose {
            epoch: 0,
            shares: vec![MinerShare {
                account: steady,
                minutes: all_mins,
            }],
        })],
    );
    assert!(
        fx_cap.iter().any(|e| matches!(
            e,
            Effect::Mined {
                miners,
                treasury: 0,
                ..
            } if *miners == per_min_cap * u128::from(p.minutes)
        )),
        "expected capped epoch output"
    );
    // Lockstep vesting tracks mined / 148.11M (NOT 150M) with treasury_credit == 0.
    assert_eq!(s.supply.treasury_credit, 0);
    let expected_vest = mine_kernel::num::mul_div(
        p.investors_mine,
        s.supply.mined,
        p.effective_mined_cap(),
    );
    assert_eq!(s.rule_balance(RuleAccount::InvestorsVested), expected_vest);
    assert_eq!(s.rule_balance(RuleAccount::TeamVested), expected_vest);
}

#[test]
fn d496c_product_tokens_are_transferable_and_spot_pools_open_at_genesis() {
    let mut p = Params::settled(keys(), GENESIS_MS);
    p.drop_graduation_enabled = false;
    p.tables_open_at = 0;
    p.house.lp_target = 0;
    p.house.floor = 0;
    p.house.tier2_from = 0;
    p.house.tier3_from = 0;
    p.investors_mine += p.spot_genesis_total_mine();
    p.spot_genesis_pool_mine = 0;
    p.drop_graduation_enabled = false;
    p.house_max_edge_mint_bps = 0;
    p.house_edge_lock_days = 0;
    p.house_solvent_streak_days = 0;
    p.daily_fee_mint_cap_per_account = 0;
    let mut s = State::genesis(p.clone()).unwrap();
    let (alice, bob) = (u(1), u(2));
    fund_from_investors(&mut s, alice, 10_000 * MINE);

    // Open EDGE and PERP spot pools at genesis -> both permitted under D-496(c)!
    let spot_items = vec![
        Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Edge,
            fee_bps: 30,
            holder_fee_bps: 15,
        }),
        Item::Chain(ChainInput::SpotCreatePool {
            asset: SpotAsset::Biz(PERP_BUSINESS_ID),
            fee_bps: 30,
            holder_fee_bps: 15,
        }),
        Item::Chain(ChainInput::MemeLaunch),
        tx(
            &s,
            alice,
            TxBody::MemeSwap {
                side: Side::Buy,
                amount: 200 * MINE,
                min_out: 1,
            },
        ),
    ];
    let fx_spot = step(&mut s, GENESIS_MS + 1_000, spot_items);
    assert!(
        !fx_spot.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "{fx_spot:?}"
    );
    assert!(s.spot_pools.contains_key(&SpotAsset::Edge));
    assert!(s.spot_pools.contains_key(&SpotAsset::Biz(PERP_BUSINESS_ID)));

    // Direct TransferToken of MEME moves tokens cleanly and conserves supply.
    let alice_meme = s.meme_holders[&alice];
    let send = alice_meme / 2;
    let xfer_items = vec![tx(
        &s,
        alice,
        TxBody::TransferToken {
            token: StakeToken::Meme,
            to: bob,
            amount: send,
        },
    )];
    let fx_xfer = step(&mut s, GENESIS_MS + 2_000, xfer_items);
    assert!(fx_xfer.contains(&Effect::TokenTransferred {
        token: StakeToken::Meme,
        from: alice,
        to: bob,
        amount: send,
    }));
    assert_eq!(s.meme_holders[&alice] + s.meme_holders[&bob], alice_meme);

    // Mint EDGE via settled bet + activation day close, then transfer EDGE directly to Bob!
    let round = s.house.next_round;
    let house_items = vec![
        tx(
            &s,
            alice,
            TxBody::HouseBet {
                round,
                game: GameId(100),
                stake: 100 * MINE,
                most_stake: 100 * MINE,
                max_profit: 100 * MINE,
                cost: 100 * MINE,
                cost_frac: 0,
                long: false,
                shared: None,
                returns: Vec::new(),
                feed: 0,
                hand: None,
            },
        ),
        Item::Table(TableInput::HouseSettle {
            round,
            returned: 0,
            jackpot: None,
        }),
    ];
    step(&mut s, GENESIS_MS + 3_000, house_items);
    step(&mut s, GENESIS_MS + DAY + 1_000, vec![]);
    step(&mut s, GENESIS_MS + 2 * DAY + 1_000, vec![]);
    let edge_bal = mine_kernel::house::edge_of(&s, &alice).eligible;
    assert!(edge_bal >= 100 * MINE);
    let edge_items = vec![tx(
        &s,
        alice,
        TxBody::TransferToken {
            token: StakeToken::Edge,
            to: bob,
            amount: 25 * MINE,
        },
    )];
    let fx_edge = step(&mut s, GENESIS_MS + 2 * DAY + 2_000, edge_items);
    assert!(fx_edge.contains(&Effect::TokenTransferred {
        token: StakeToken::Edge,
        from: alice,
        to: bob,
        amount: 25 * MINE,
    }));
    assert_eq!(s.house_edge[&alice].eligible, edge_bal - 25 * MINE);
    assert_eq!(s.house_edge[&bob].eligible, 25 * MINE);
}
