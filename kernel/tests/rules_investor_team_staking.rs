//! D-436 integration and real-magnitude property tests for Investor & Team custody `veMINE` /
//! `veDROP` staking and Team's 30%-funded ordinary agent fleet.
//!
//! Proves at real `1e22–1e25` wei magnitudes:
//! 1. `d489_investors` custody vault receives `1:2:2` lockstep-vested `MINE`, locks into `veMINE`
//!    (`1–60` months) via 3-of-5 quorum, extends locks, respects `1d` warmup + `14d` fee stream,
//!    claims pro-rata `veMINE` fees, and withdraws upon expiry with `0` wei conservation drift.
//! 2. `d489_team` custody vault stakes part of its vested `MINE` into `veMINE`, stakes `veDROP`
//!    (`AssetId::product(...)`), and transfers the remainder to an ordinary Team agent wallet
//!    (outside `ProjectKeys::bots`), which plays `EDGE`/`RAKE`, earns drop tokens & `veDROP`, and
//!    stakes identically to any ordinary player (100% owned by Team).
//! 3. `d489_treasury` custody can stake via quorum while service/operator keys (`faucet_operator`,
//!    `ProjectKeys::bots`, `ProjectKeys::fleet`) and direct non-quorum calls remain strictly
//!    blocked.

mod common;

use common::{u, GENESIS_MS};
use mine_kernel::biz::{
    AttributionFormat, Cadence, ClaimStyle, IssuanceBasis, IssuanceRule, IssuanceTiming, PoolCall,
    PoolLedger, PoolState, ProductEntry, Rate, Receipt, ReceiptKey, RevenueSource,
};
use mine_kernel::custody::{
    Action, Call, Change, Config, GenesisCustody, ProposalId, Slot, DAY_MS, MIN_PROPOSAL_MS,
    ROTATE_DELAY_MS,
};
use mine_kernel::effect::{Effect, Refusal};
use mine_kernel::input::{
    BlockInputs, Item, MinerShare, MiningClose, TableInput, Tx, TxBody,
};
use mine_kernel::invariants::{check_block, check_state, issued_mine, total_mine};
use mine_kernel::num::mul_div;
use mine_kernel::params::{Params, ProjectKeys};
use mine_kernel::staking::pending_claimable;
use mine_kernel::types::{
    business_ids, AccountId, AssetId, GameId, ProductId, RuleAccount, StakeToken,
};
use mine_kernel::{apply, Amount, State, MINE};
use proptest::prelude::*;

fn k(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn step(s: &mut State, time_ms: u64, items: Vec<Item>) -> Vec<Effect> {
    let before = s.clone();
    let inputs = BlockInputs {
        height: s.height + 1,
        time_ms,
        seed: [43u8; 32],
        beacon: None,
        items,
    };
    let (next, fx) = apply(s, &inputs);
    check_block(&before, &next, &fx).expect("block invariants must hold");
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

fn step_tx(s: &mut State, time_ms: u64, signer: AccountId, body: TxBody) -> Vec<Effect> {
    let item = tx(s, signer, body);
    step(s, time_ms, vec![item])
}

fn assert_no_refusal(fx: &[Effect]) {
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::Refused { .. } | Effect::BlockRefused(_))),
        "unexpected refusal in {fx:?}"
    );
}

struct D489Fixture {
    inv_id: AccountId,
    inv_signers: [AccountId; 5],
    team_id: AccountId,
    team_signers: [AccountId; 5],
    treas_id: AccountId,
    treas_signers: [AccountId; 7],
    faucet_op: AccountId,
    proto_bot: AccountId,
    fleet_miner: AccountId,
}

fn build_d489_state(epoch_pool: Amount, drop_graduation_enabled: bool) -> (State, D489Fixture) {
    let inv_signers = [k(11), k(12), k(13), k(14), k(15)];
    let inv_guards = [k(21), k(22), k(23), k(24), k(25)];
    let team_signers = [k(31), k(32), k(33), k(34), k(35)];
    let team_guards = [k(41), k(42), k(43), k(44), k(45)];
    let treas_signers = [k(51), k(52), k(53), k(54), k(55), k(56), k(57)];
    let treas_guards = [k(61), k(62), k(63), k(64), k(65)];

    let inv_cfg = Config::d489_investors(inv_signers, inv_guards, [1u8; 32])
        .expect("valid D-489 investors config");
    let team_cfg =
        Config::d489_team(team_signers, team_guards, [2u8; 32]).expect("valid D-489 team config");
    let treas_cfg = Config::d489_treasury(treas_signers, treas_guards, [3u8; 32])
        .expect("valid D-489 treasury config");

    let inv_id = inv_cfg.address();
    let team_id = team_cfg.address();
    let treas_id = treas_cfg.address();

    let faucet_op = k(201);
    let proto_bot = k(202);
    let fleet_miner = k(203);

    let keys = ProjectKeys {
        treasury: treas_id,
        faucet_operator: faucet_op,
        bots: vec![proto_bot],
        fleet: vec![fleet_miner],
    };

    let custody = GenesisCustody {
        investors: Some(inv_cfg),
        team: Some(team_cfg),
        treasury: Some(treas_cfg),
    };
    custody
        .verify_d489_mainnet(treas_id)
        .expect("D-489 mainnet custody config must verify");

    let mut p = Params::settled(keys, GENESIS_MS);
    // Keep real 1d warmup (72 epochs), 14d stream (1,008 epochs), 1B supply, 300M/300M lockstep.
    // Disable full_crowd / daily mining cap so a single test miner can vest real 1e22-1e25 wei
    // balances through genuine `MiningClose` epochs without manual balance mutation.
    p.full_crowd = 0;
    p.mining_daily_cap = 0;
    p.drop_graduation_enabled = drop_graduation_enabled;
    p.epoch_pool = epoch_pool;
    p.halving_epochs = (p.effective_mined_cap() / (2 * epoch_pool)).max(1) as u64;
    // Ensure epoch_pool fits within mined_cap cleanly.
    let mut s = State::genesis(p).expect("settled genesis must succeed");
    s.install_genesis_custody(&custody)
        .expect("install D-489 genesis custody");

    // Pre-create signer accounts so they can sign custody proposals cleanly.
    for signer in inv_signers
        .into_iter()
        .chain(team_signers)
        .chain(treas_signers)
    {
        s.accounts.insert(signer, mine_kernel::Account::default());
    }

    (
        s,
        D489Fixture {
            inv_id,
            inv_signers,
            team_id,
            team_signers,
            treas_id,
            treas_signers,
            faucet_op,
            proto_bot,
            fleet_miner,
        },
    )
}

/// Executes a `Slot::Main` custody proposal with `threshold` distinct signers (default delay = 0
/// or explicit `extra_delay_ms` for >1M MINE transfers).
fn exec_custody_main(
    s: &mut State,
    vault: AccountId,
    signers: &[AccountId],
    threshold: usize,
    action: Action,
    extra_delay_ms: u64,
) -> Vec<Effect> {
    let nonce = s.custody[&vault].next_nonce;
    let t_prop = s.time_ms + 1_000;
    let expires_ms = t_prop + extra_delay_ms + MIN_PROPOSAL_MS;
    let fx_p = step_tx(
        s,
        t_prop,
        signers[0],
        TxBody::Custody(Call::Propose {
            account: vault,
            slot: Slot::Main,
            nonce,
            expires_ms,
            action,
        }),
    );
    assert_no_refusal(&fx_p);
    let pid: ProposalId = s.custody[&vault].proposals[0]
        .as_ref()
        .expect("proposal stored")
        .id(vault, Slot::Main);
    for signer in &signers[1..threshold] {
        let t_app = s.time_ms + 1_000;
        let fx_a = step_tx(s, t_app, *signer, TxBody::Custody(Call::Approve(pid)));
        assert_no_refusal(&fx_a);
    }
    let t_exec = s.time_ms + extra_delay_ms + 1_000;
    let fx_e = step_tx(s, t_exec, signers[0], TxBody::Custody(Call::Execute(pid)));
    assert_no_refusal(&fx_e);
    fx_e
}

/// Runs `epochs` full mining epochs credited to `miner`, releasing lockstep 1:2:2 vested MINE
/// into `d489_investors` and `d489_team` with 0 wei drift.
fn mine_epochs(s: &mut State, miner: AccountId, epochs: u64) {
    let all_minutes = (1u64 << s.params.minutes) - 1;
    let start_epoch = s.mining.next_epoch;
    for i in 0..epochs {
        let ep = start_epoch + i;
        let target_ms = s.params.genesis_ms
            + (ep + s.params.credit_after_epochs) * s.params.epoch_ms
            + 1_000;
        let t = target_ms.max(s.time_ms + 1_000);
        let fx = step(
            s,
            t,
            vec![Item::Mining(MiningClose {
                epoch: ep,
                shares: vec![MinerShare {
                    account: miner,
                    minutes: all_minutes,
                }],
            })],
        );
        assert!(
            fx.iter().any(|e| matches!(e, Effect::Mined { miners, .. } if *miners > 0)),
            "expected positive mining payout in epoch {ep}: {fx:?}"
        );
    }
}

/// Routes `amount` of MINE from `payer` into `fee_router` for `token`, preserving exact supply.
fn inject_protocol_fee(s: &mut State, payer: AccountId, token: StakeToken, amount: Amount) {
    let mut acc = s.accounts.get(&payer).cloned().expect("payer exists");
    assert!(acc.mine >= amount, "payer lacks MINE for fee injection");
    acc.mine -= amount;
    s.accounts.insert(payer, acc);
    let mut fx = Vec::new();
    mine_kernel::fee_router::route(s, token, amount, &mut fx).expect("fee route must succeed");
    check_state(s).expect("state invariants must hold after fee route");
}

/// Advances `count` mining epochs one epoch at a time so `14d` linear fee-stream drips settle.
fn advance_epochs(s: &mut State, count: u64) {
    let ep_ms = s.params.epoch_ms;
    for _ in 0..count {
        let next_t = s.time_ms + ep_ms;
        let inputs = BlockInputs {
            height: s.height + 1,
            time_ms: next_t,
            seed: [43u8; 32],
            beacon: None,
            items: vec![],
        };
        mine_kernel::apply_in_place(s, &inputs);
    }
    check_state(s).expect("state invariants must hold after epoch stream");
}

#[test]
fn investors_d489_custody_lockstep_vest_vemine_stake_warmup_stream_extend_claim_and_withdraw_real_magnitude() {
    // Choose epoch_pool = 1_000_000 MINE so 6 finalized epochs mine 6M MINE (~4% of 148.11M cap),
    // releasing ~12.15M MINE (~1.215e25 wei) each to d489_investors and d489_team via exact
    // lockstep `vest_lockstep`.
    let (mut s, f) = build_d489_state(1_000_000 * MINE, true);
    let miner = u(1);
    let community_staker = u(2);

    mine_epochs(&mut s, miner, 6);

    // Verify exact 1:2:2 lockstep vesting at real 1e25 wei magnitude (0 wei drift).
    let expected_vested = mul_div(
        s.params.investors_mine,
        s.supply.mined,
        s.params.effective_mined_cap(),
    );
    assert!(
        expected_vested >= 10_000_000 * MINE,
        "expected >= 1e25 wei vested, got {expected_vested}"
    );
    assert_eq!(s.accounts[&f.inv_id].mine, expected_vested);
    assert_eq!(s.accounts[&f.team_id].mine, expected_vested);
    assert_eq!(
        s.rule_balance(RuleAccount::Investors) + s.investors_vested_total,
        s.params.investors_mine
    );
    assert_eq!(
        s.rule_balance(RuleAccount::Team) + s.team_vested_total,
        s.params.team_mine
    );
    assert_eq!(total_mine(&s), issued_mine(&s));

    // Give community_staker 2,000,000 MINE (2e24 wei) from miner so we can check pro-rata veMINE
    // revenue sharing between d489_investors (10M MINE) and an ordinary community staker (2M MINE).
    let t_tr = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_tr,
        miner,
        TxBody::Transfer {
            to: community_staker,
            asset: mine_kernel::Asset::Mine,
            amount: 2_000_000 * MINE,
            tag: 0,
        },
    ));

    // Lock 10,000,000 MINE (1e25 wei) from d489_investors into veMINE for 12 months via 3-of-5 quorum.
    let inv_stake: Amount = 10_000_000 * MINE;
    let fx_stake = exec_custody_main(
        &mut s,
        f.inv_id,
        &f.inv_signers,
        3,
        Action::Stake {
            asset: AssetId::MINE,
            amount: inv_stake,
            months: 12,
        },
        0,
    );
    assert!(fx_stake.iter().any(|e| matches!(
        e,
        Effect::VeLocked {
            account,
            token: StakeToken::Mine,
            amount,
            auto_extend: false,
            ..
        } if *account == f.inv_id && *amount == inv_stake
    )));
    assert!(fx_stake.iter().any(|e| matches!(
        e,
        Effect::Custody {
            account,
            change: Change::Staked(_, AssetId::MINE, amt, 12),
            ..
        } if *account == f.inv_id && *amt == inv_stake
    )));
    assert_eq!(s.ve_locks[&(StakeToken::Mine, f.inv_id)].amount, inv_stake);
    assert_eq!(s.accounts[&f.inv_id].mine, expected_vested - inv_stake);

    // Extend d489_investors' lock from 12 months to 60 months via Action::Stake { amount: 0, months: 60 }.
    let unlock_before = s.ve_locks[&(StakeToken::Mine, f.inv_id)].unlock_ms;
    let fx_ext = exec_custody_main(
        &mut s,
        f.inv_id,
        &f.inv_signers,
        3,
        Action::Stake {
            asset: AssetId::MINE,
            amount: 0,
            months: 60,
        },
        0,
    );
    assert!(fx_ext.iter().any(|e| matches!(
        e,
        Effect::VeUpdated {
            account,
            token: StakeToken::Mine,
            unlock_ms,
            auto_extend: false,
        } if *account == f.inv_id && *unlock_ms > unlock_before
    )));
    let inv_unlock_ms = s.ve_locks[&(StakeToken::Mine, f.inv_id)].unlock_ms;

    // Community staker locks 2,000,000 MINE (2e24 wei) for 60 months in the same epoch -> 5:1 ratio.
    let comm_stake: Amount = 2_000_000 * MINE;
    let t_comm = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_comm,
        community_staker,
        TxBody::VeLock {
            token: StakeToken::Mine,
            amount: comm_stake,
            months: 60,
            auto_extend: false,
        },
    ));

    // Inject 120,000 MINE (1.2e23 wei) of veMINE fee revenue from miner.
    let fee_amount: Amount = 120_000 * MINE;
    inject_protocol_fee(&mut s, miner, StakeToken::Mine, fee_amount);

    // During the 1d (72-epoch) warmup, neither staker has earned claimable fees yet!
    advance_epochs(&mut s, 36);
    assert_eq!(pending_claimable(&s, StakeToken::Mine, f.inv_id), 0);
    assert_eq!(pending_claimable(&s, StakeToken::Mine, community_staker), 0);

    // Advance past remaining 1d warmup + full 14d (1,008-epoch) stream + margin.
    let epochs_needed = s.params.ve_warmup_epochs + s.params.ve_stream_epochs + 20;
    advance_epochs(&mut s, epochs_needed);

    let inv_pending = pending_claimable(&s, StakeToken::Mine, f.inv_id);
    let comm_pending = pending_claimable(&s, StakeToken::Mine, community_staker);
    // 10M vs 2M at 60m -> Investors earn exact ~5/6 and Community earns exact ~1/6 of settled fees.
    let pool_settled = s.ve_pools[&StakeToken::Mine].settled_fees;
    assert!(
        pool_settled >= fee_amount - MINE,
        "full 14d stream must settle routed fees (settled={pool_settled}, fee={fee_amount})"
    );
    assert!(
        inv_pending > 99_000 * MINE && inv_pending <= 101_000 * MINE,
        "expected ~100k MINE pro-rata fee for investors, got {inv_pending}"
    );
    assert!(
        comm_pending > 19_000 * MINE && comm_pending <= 21_000 * MINE,
        "expected ~20k MINE pro-rata fee for community, got {comm_pending}"
    );
    assert!(
        inv_pending + comm_pending <= pool_settled,
        "distributed fees must never exceed settled pool fees: inv={inv_pending} comm={comm_pending} sum={} settled={pool_settled}",
        inv_pending + comm_pending,
    );

    // Claim veMINE fee revenue into d489_investors via 3-of-5 quorum Action::ClaimFees(MINE).
    let inv_bal_before_claim = s.accounts[&f.inv_id].mine;
    let fx_claim = exec_custody_main(
        &mut s,
        f.inv_id,
        &f.inv_signers,
        3,
        Action::ClaimFees {
            asset: AssetId::MINE,
        },
        0,
    );
    assert!(fx_claim.iter().any(|e| matches!(
        e,
        Effect::VeClaimed {
            account,
            token: StakeToken::Mine,
            amount,
        } if *account == f.inv_id && *amount == inv_pending
    )));
    assert!(fx_claim.iter().any(|e| matches!(
        e,
        Effect::Custody {
            account,
            change: Change::FeesClaimed(_, AssetId::MINE),
            ..
        } if *account == f.inv_id
    )));
    assert_eq!(s.accounts[&f.inv_id].mine, inv_bal_before_claim + inv_pending);

    // Repeat claim immediately refuses with ZeroAmount.
    let nonce_dup = s.custody[&f.inv_id].next_nonce;
    let t_dup = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_dup,
        f.inv_signers[0],
        TxBody::Custody(Call::Propose {
            account: f.inv_id,
            slot: Slot::Main,
            nonce: nonce_dup,
            expires_ms: t_dup + MIN_PROPOSAL_MS,
            action: Action::ClaimFees {
                asset: AssetId::MINE,
            },
        }),
    ));
    let pid_dup = s.custody[&f.inv_id].proposals[0]
        .as_ref()
        .unwrap()
        .id(f.inv_id, Slot::Main);
    assert_no_refusal(&step_tx(
        &mut s,
        t_dup + 1_000,
        f.inv_signers[1],
        TxBody::Custody(Call::Approve(pid_dup)),
    ));
    assert_no_refusal(&step_tx(
        &mut s,
        t_dup + 2_000,
        f.inv_signers[2],
        TxBody::Custody(Call::Approve(pid_dup)),
    ));
    let fx_dup = step_tx(
        &mut s,
        t_dup + 3_000,
        f.inv_signers[0],
        TxBody::Custody(Call::Execute(pid_dup)),
    );
    assert!(fx_dup.contains(&Effect::Refused {
        item: 0,
        why: Refusal::ZeroAmount,
    }));

    // Early withdrawal before 60-month unlock refuses with Refusal::Locked.
    let t_early = s.time_ms + MIN_PROPOSAL_MS + 1_000;
    let nonce_early = s.custody[&f.inv_id].next_nonce;
    assert_no_refusal(&step_tx(
        &mut s,
        t_early,
        f.inv_signers[0],
        TxBody::Custody(Call::Propose {
            account: f.inv_id,
            slot: Slot::Main,
            nonce: nonce_early,
            expires_ms: t_early + MIN_PROPOSAL_MS,
            action: Action::Unstake {
                asset: AssetId::MINE,
                amount: inv_stake,
            },
        }),
    ));
    let pid_early = s.custody[&f.inv_id].proposals[0]
        .as_ref()
        .unwrap()
        .id(f.inv_id, Slot::Main);
    assert_no_refusal(&step_tx(
        &mut s,
        t_early + 1_000,
        f.inv_signers[1],
        TxBody::Custody(Call::Approve(pid_early)),
    ));
    assert_no_refusal(&step_tx(
        &mut s,
        t_early + 2_000,
        f.inv_signers[2],
        TxBody::Custody(Call::Approve(pid_early)),
    ));
    let fx_early = step_tx(
        &mut s,
        t_early + 3_000,
        f.inv_signers[0],
        TxBody::Custody(Call::Execute(pid_early)),
    );
    assert!(fx_early.contains(&Effect::Refused {
        item: 0,
        why: Refusal::Locked,
    }));

    // Advance past 60-month unlock expiry and withdraw full 10M MINE principal cleanly.
    let t_expired = inv_unlock_ms + s.params.epoch_ms;
    step(&mut s, t_expired, vec![]);
    let inv_bal_before_wd = s.accounts[&f.inv_id].mine;
    let trailing = pending_claimable(&s, StakeToken::Mine, f.inv_id);
    let fx_wd = exec_custody_main(
        &mut s,
        f.inv_id,
        &f.inv_signers,
        3,
        Action::Unstake {
            asset: AssetId::MINE,
            amount: inv_stake,
        },
        0,
    );
    assert!(fx_wd.iter().any(|e| matches!(
        e,
        Effect::VeWithdrawn {
            account,
            token: StakeToken::Mine,
            amount,
        } if *account == f.inv_id && *amount == inv_stake
    )));
    assert!(fx_wd.iter().any(|e| matches!(
        e,
        Effect::Custody {
            account,
            change: Change::Unstaked(_, AssetId::MINE, amt),
            ..
        } if *account == f.inv_id && *amt == inv_stake
    )));
    assert!(!s.ve_locks.contains_key(&(StakeToken::Mine, f.inv_id)));
    assert_eq!(
        s.accounts[&f.inv_id].mine,
        inv_bal_before_wd + inv_stake + trailing
    );
    // Exact 0 wei conservation drift across entire lifecycle!
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("final state invariants must hold");
}

#[test]
fn team_d489_custody_stakes_vemine_and_funds_ordinary_agent_fleet_playing_edge_and_rake() {
    // Disable graduation lock on transfer so Team's agent can also send earned RAKE to d489_team
    // for custody veDROP staking verification, while keeping real 60d/180d earn-locks active.
    let (mut s, f) = build_d489_state(1_000_000 * MINE, false);
    s.params.ve_warmup_epochs = 72;
    s.params.ve_stream_epochs = 72;
    s.params.daily_fee_mint_cap_per_account = 0;
    // Set house floor below the 200 MINE bootstrap play (and disable adaptive lp_target) so the
    // 7-day solvent streak activates matured 180d EDGE units cleanly for `veEDGE` staking.
    s.params.house.lp_target = 0;
    s.params.house.floor = 100 * MINE;

    // Activate RAKE business pool so players & Team agent earn RAKE drop tokens from play.
    let mut rake_manifest = s.biz_pools[&business_ids::PERP].manifest.clone();
    rake_manifest.business_id = business_ids::RAKE;
    rake_manifest.revenue_sources = vec![RevenueSource::VenueFee {
        venue: business_ids::RAKE.0,
    }];
    rake_manifest.ownership_asset.transferable = true;
    rake_manifest.issuance_rule = IssuanceRule {
        timing: IssuanceTiming::AtSettle,
        basis: IssuanceBasis::AttributedRevenue,
        rate: Rate { num: 1, den: 1 },
        curve: None,
    };
    rake_manifest.distribution_rule.min_sharing = 0;
    rake_manifest.distribution_rule.cadence = Cadence::Daily;
    rake_manifest.lifecycle.state = PoolState::Active;
    let mut rake_ledger = PoolLedger {
        manifest: rake_manifest,
        ..Default::default()
    };
    rake_ledger.manifest.eligibility_rule.delay_closes = 1;
    s.biz_pools.insert(business_ids::RAKE, rake_ledger);
    s.biz_products.insert(
        (business_ids::RAKE, ProductId(1)),
        ProductEntry {
            product: ProductId(1),
            claim_style: ClaimStyle::AtSettle,
            open: true,
            rules_hash: [0u8; 32],
            attribution: AttributionFormat::Settlement,
        },
    );

    let miner = u(1);
    let team_agent = u(77); // Ordinary wallet funded from Team's 30% — NOT in ProjectKeys::bots!
    let alice = u(78); // Ordinary community player for side-by-side parity check.

    assert!(
        !s.params.keys.bots.contains(&team_agent),
        "Team's 30%-funded agent fleet wallet must NOT be in ProjectKeys::bots"
    );
    assert!(!s.is_project_key(&team_agent));

    mine_epochs(&mut s, miner, 6);
    let team_vested = s.accounts[&f.team_id].mine;
    assert!(team_vested >= 10_000_000 * MINE);

    // 1. d489_team stakes 6,000,000 MINE (6e24 wei) into veMINE for 60 months via 3-of-5 quorum.
    let team_stake: Amount = 6_000_000 * MINE;
    exec_custody_main(
        &mut s,
        f.team_id,
        &f.team_signers,
        3,
        Action::Stake {
            asset: AssetId::MINE,
            amount: team_stake,
            months: 60,
        },
        0,
    );
    assert_eq!(s.ve_locks[&(StakeToken::Mine, f.team_id)].amount, team_stake);

    // 2. d489_team transfers 4,000,000 MINE (4e24 wei, >1M timelock = 48h) to Team's active agent wallet.
    let agent_bankroll: Amount = 4_000_000 * MINE;
    exec_custody_main(
        &mut s,
        f.team_id,
        &f.team_signers,
        3,
        Action::Transfer {
            asset: AssetId::MINE,
            to: team_agent,
            amount: agent_bankroll,
        },
        ROTATE_DELAY_MS,
    );
    assert_eq!(s.accounts[&team_agent].mine, agent_bankroll);

    // Fund ordinary player Alice with matching 1,000,000 MINE from miner.
    let t_alice = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_alice,
        miner,
        TxBody::Transfer {
            to: alice,
            asset: mine_kernel::Asset::Mine,
            amount: 1_000_000 * MINE,
            tag: 0,
        },
    ));

    // 3. EDGE house play parity: Team agent and Alice place identical EDGE bets and settle.
    let stake_amt = 100 * MINE;
    let cost_amt = 10 * MINE;
    let max_profit = 100 * MINE;
    let bet_body = |round: u64| TxBody::HouseBet {
        hand: None,
        round,
        game: GameId(100),
        stake: stake_amt,
        most_stake: stake_amt,
        max_profit,
        cost: cost_amt,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };

    // Protocol bot (ProjectKeys::bots) is barred from HouseBet (zero-mint house-seating only).
    let t_bot = s.time_ms + 1_000;
    let fx_bot = step_tx(&mut s, t_bot, f.proto_bot, bet_body(1));
    assert!(fx_bot.contains(&Effect::Refused {
        item: 0,
        why: Refusal::NotAllowed,
    }));

    // Team agent and Alice each bet and lose 100 MINE (seeding zero-bankroll house + earning EDGE),
    // then bet and win to prove Team agent collects full game winnings identically to Alice.
    let t_b1 = s.time_ms + 1_000;
    let bet_items = vec![
        tx(&s, team_agent, bet_body(10)),
        tx(&s, alice, bet_body(11)),
    ];
    assert_no_refusal(&step(&mut s, t_b1, bet_items));
    let t_o1 = s.time_ms + 1_000;
    step(
        &mut s,
        t_o1,
        vec![
            Item::Table(TableInput::HouseSettle {
                round: 10,
                returned: 0,
                jackpot: None,
            }),
            Item::Table(TableInput::HouseSettle {
                round: 11,
                returned: 0,
                jackpot: None,
            }),
        ],
    );
    // Identical pending EDGE minted for Team agent and Alice!
    let sum_pending = |v: &[(u64, Amount)]| v.iter().map(|(_, u)| *u).sum::<Amount>();
    let agent_edge_r10 = sum_pending(&s.house_edge[&team_agent].pending);
    let alice_edge_r11 = sum_pending(&s.house_edge[&alice].pending);
    assert!(agent_edge_r10 > 0, "Team agent must earn EDGE tokens");
    // Under R4 adaptive lp_target (100k MINE), round 10 settles at cash=0 (2.0000x) and round 11
    // settles immediately after at cash=100 MINE (1.9990x), a 0.05% bootstrap taper step.
    assert!(
        agent_edge_r10 >= alice_edge_r11
            && agent_edge_r10 - alice_edge_r11 <= mine_kernel::num::part(agent_edge_r10, 10),
        "Team agent ({agent_edge_r10}) must earn EDGE identically to ordinary player Alice ({alice_edge_r11}) up to bootstrap cash step"
    );

    // Winning round: Team agent wins full 150 MINE gross payout, 100% owned by Team.
    let bal_before_win = s.accounts[&team_agent].mine;
    let t_b2 = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(&mut s, t_b2, team_agent, bet_body(12)));
    let t_o2 = s.time_ms + 1_000;
    step(
        &mut s,
        t_o2,
        vec![Item::Table(TableInput::HouseSettle {
            round: 12,
            returned: 150 * MINE,
            jackpot: None,
        })],
    );
    assert_eq!(s.accounts[&team_agent].mine, bal_before_win + 50 * MINE);
    let agent_edge_total = sum_pending(&s.house_edge[&team_agent].pending);
    assert!(
        agent_edge_total > agent_edge_r10,
        "Winning round also mints EDGE for Team agent"
    );

    // 4. RAKE play parity: Team agent, Alice, and proto_bot record identical RAKE venue fees.
    let rake_fee = 500 * MINE;
    for payer in [team_agent, alice, f.proto_bot] {
        let t_r = s.time_ms + 1_000;
        let next_h = s.height + 1;
        step(
            &mut s,
            t_r,
            vec![Item::Table(TableInput::Pool {
                business: business_ids::RAKE,
                call: PoolCall::RecordRevenue {
                    receipt: Receipt {
                        key: ReceiptKey {
                            business: business_ids::RAKE,
                            product: ProductId(1),
                            activity: next_h,
                        },
                        policy_version: 1,
                        account: Some(payer),
                        height: next_h,
                        item: 0,
                        amount: rake_fee,
                        asset: mine_kernel::Asset::Mine,
                        kind: RevenueSource::VenueFee {
                            venue: business_ids::RAKE.0,
                        },
                    },
                },
            })],
        );
    }

    // Advance 185 days so both 60d RAKE earn-lock and 180d EDGE earn-lock mature!
    let t_mature = s.time_ms + 185 * DAY_MS;
    step(&mut s, t_mature, vec![]);

    let agent_rake_total = sum_pending(&s.biz_accounts[&(business_ids::RAKE, team_agent)].pending)
        + s.biz_accounts[&(business_ids::RAKE, team_agent)].eligible;
    let alice_rake_total = sum_pending(&s.biz_accounts[&(business_ids::RAKE, alice)].pending)
        + s.biz_accounts[&(business_ids::RAKE, alice)].eligible;
    assert!(agent_rake_total > 0, "Team agent must earn RAKE tokens");
    assert_eq!(
        agent_rake_total, alice_rake_total,
        "Team agent must earn RAKE identically to ordinary player Alice"
    );
    assert!(
        !s.biz_accounts.contains_key(&(business_ids::RAKE, f.proto_bot)),
        "Protocol bot in ProjectKeys::bots must mint 0 RAKE tokens"
    );

    // Team agent stakes earned EDGE into veEDGE, half of earned RAKE into veRAKE, and 500k MINE
    // into veMINE identically to any ordinary player!
    let half_rake = agent_rake_total / 2;
    let t_ve = s.time_ms + 1_000;
    let agent_nonce = s.accounts.get(&team_agent).map_or(0, |a| a.nonce);
    let ve_items = vec![
        Item::Tx(Tx {
            signer: team_agent,
            nonce: agent_nonce,
            body: TxBody::VeLock {
                token: StakeToken::Edge,
                amount: agent_edge_total,
                months: 12,
                auto_extend: false,
            },
        }),
        Item::Tx(Tx {
            signer: team_agent,
            nonce: agent_nonce + 1,
            body: TxBody::VeLock {
                token: StakeToken::Rake,
                amount: half_rake,
                months: 12,
                auto_extend: false,
            },
        }),
        Item::Tx(Tx {
            signer: team_agent,
            nonce: agent_nonce + 2,
            body: TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 500_000 * MINE,
                months: 24,
                auto_extend: false,
            },
        }),
        tx(
            &s,
            alice,
            TxBody::VeLock {
                token: StakeToken::Rake,
                amount: half_rake,
                months: 12,
                auto_extend: false,
            },
        ),
    ];
    assert_no_refusal(&step(&mut s, t_ve, ve_items));
    assert_eq!(
        s.ve_locks[&(StakeToken::Edge, team_agent)].amount,
        agent_edge_total
    );
    assert_eq!(
        s.ve_locks[&(StakeToken::Rake, team_agent)].amount,
        half_rake
    );
    assert_eq!(
        s.ve_locks[&(StakeToken::Mine, team_agent)].amount,
        500_000 * MINE
    );

    // 5. Team agent transfers the remaining half of its RAKE to d489_team custody vault, and
    // d489_team locks it into veRAKE (`veDROP`), accrues & claims `veRAKE` fees, and withdraws!
    let custody_rake = agent_rake_total - half_rake;
    let t_xfer = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_xfer,
        team_agent,
        TxBody::TransferToken {
            token: StakeToken::Rake,
            to: f.team_id,
            amount: custody_rake,
        },
    ));
    exec_custody_main(
        &mut s,
        f.team_id,
        &f.team_signers,
        3,
        Action::Stake {
            asset: AssetId::product(business_ids::RAKE),
            amount: custody_rake,
            months: 1,
        },
        0,
    );
    assert_eq!(
        s.ve_locks[&(StakeToken::Rake, f.team_id)].amount,
        custody_rake
    );

    // Route 30,000 MINE (3e22 wei) of RAKE fees and stream across warmup + stream window.
    inject_protocol_fee(&mut s, miner, StakeToken::Rake, 30_000 * MINE);
    let stream_eps = s.params.ve_warmup_epochs + s.params.ve_stream_epochs + 20;
    advance_epochs(&mut s, stream_eps);

    // Team agent and Alice earn exact identical veRAKE fees; d489_team earns its pro-rata veRAKE
    // fees and claims via custody quorum!
    let agent_rake_fees = pending_claimable(&s, StakeToken::Rake, team_agent);
    let alice_rake_fees = pending_claimable(&s, StakeToken::Rake, alice);
    let custody_rake_fees = pending_claimable(&s, StakeToken::Rake, f.team_id);
    assert!(agent_rake_fees > 0);
    assert_eq!(
        agent_rake_fees, alice_rake_fees,
        "Team agent veDROP yield must match ordinary player Alice wei-for-wei"
    );
    assert!(custody_rake_fees > 0, "d489_team veDROP lock must accrue fees");

    let team_bal_before = s.accounts[&f.team_id].mine;
    exec_custody_main(
        &mut s,
        f.team_id,
        &f.team_signers,
        3,
        Action::ClaimFees {
            asset: AssetId::product(business_ids::RAKE),
        },
        0,
    );
    assert_eq!(s.accounts[&f.team_id].mine, team_bal_before + custody_rake_fees);

    // Advance past d489_team's 1-month veRAKE unlock and withdraw via Action::Unstake(product(RAKE)).
    let rake_unlock = s.ve_locks[&(StakeToken::Rake, f.team_id)].unlock_ms;
    let t_rake_exp = rake_unlock + s.params.epoch_ms;
    step(&mut s, t_rake_exp, vec![]);
    exec_custody_main(
        &mut s,
        f.team_id,
        &f.team_signers,
        3,
        Action::Unstake {
            asset: AssetId::product(business_ids::RAKE),
            amount: custody_rake,
        },
        0,
    );
    assert!(!s.ve_locks.contains_key(&(StakeToken::Rake, f.team_id)));
    assert_eq!(
        s.biz_accounts[&(business_ids::RAKE, f.team_id)].eligible,
        custody_rake
    );

    // Team agent claims its own veRAKE fees cleanly (including any 60-day Guard C backlog stream
    // that continued dripping between line 930 and `rake_unlock`).
    let agent_rake_fees_final = pending_claimable(&s, StakeToken::Rake, team_agent);
    assert!(agent_rake_fees_final >= agent_rake_fees);
    let agent_before = s.accounts[&team_agent].mine;
    let t_ac = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_ac,
        team_agent,
        TxBody::VeClaim {
            token: StakeToken::Rake,
        },
    ));
    assert_eq!(
        s.accounts[&team_agent].mine,
        agent_before + agent_rake_fees_final
    );

    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("final invariants must hold");
}

#[test]
fn d489_treasury_custody_can_ve_stake_while_service_keys_and_direct_vault_calls_are_blocked() {
    let (mut s, f) = build_d489_state(1_000_000 * MINE, true);
    let miner = u(1);
    mine_epochs(&mut s, miner, 2);

    // Fund d489_treasury custody vault with 50,000 MINE (5e22 wei) from miner.
    let t_fund = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_fund,
        miner,
        TxBody::Transfer {
            to: f.treas_id,
            asset: mine_kernel::Asset::Mine,
            amount: 50_000 * MINE,
            tag: 0,
        },
    ));

    // Service keys (faucet_operator, ProjectKeys::bots, ProjectKeys::fleet) remain strictly barred
    // from VeLock!
    for svc in [f.faucet_op, f.proto_bot, f.fleet_miner] {
        let t_s = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t_s,
            svc,
            TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 100 * MINE,
                months: 12,
                auto_extend: false,
            },
        );
        assert!(
            fx.contains(&Effect::Refused {
                item: 0,
                why: Refusal::NotAllowed,
            }),
            "service key {svc:?} must be barred from VeLock: {fx:?}"
        );
    }

    // Direct non-quorum VeLock / VeClaim / VeExtend / VeWithdraw signed as a custody vault address
    // MUST be refused with Refusal::NotAllowed.
    for vault in [f.inv_id, f.team_id, f.treas_id] {
        let t_d = s.time_ms + 1_000;
        let fx = step_tx(
            &mut s,
            t_d,
            vault,
            TxBody::VeLock {
                token: StakeToken::Mine,
                amount: 100 * MINE,
                months: 12,
                auto_extend: false,
            },
        );
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Refused {
                    item: 0,
                    why: Refusal::NotOwner | Refusal::NotAllowed,
                }
            )),
            "direct VeLock bypassing custody quorum must be refused for {vault:?}: {fx:?}"
        );
    }

    // d489_treasury (4-of-7 quorum) CAN lock MINE into veMINE via custody quorum and passes
    // check_ve_staking invariant (`invariants.rs`)!
    exec_custody_main(
        &mut s,
        f.treas_id,
        &f.treas_signers,
        4,
        Action::Stake {
            asset: AssetId::MINE,
            amount: 50_000 * MINE,
            months: 6,
        },
        0,
    );
    assert_eq!(
        s.ve_locks[&(StakeToken::Mine, f.treas_id)].amount,
        50_000 * MINE
    );

    // Non-stakeable asset (AssetId::USDC) refused at Propose.
    let t_bad = s.time_ms + 1_000;
    let inv_next_nonce = s.custody[&f.inv_id].next_nonce;
    let fx_usdc = step_tx(
        &mut s,
        t_bad,
        f.inv_signers[0],
        TxBody::Custody(Call::Propose {
            account: f.inv_id,
            slot: Slot::Main,
            nonce: inv_next_nonce,
            expires_ms: t_bad + MIN_PROPOSAL_MS,
            action: Action::Stake {
                asset: AssetId::USDC,
                amount: 100 * MINE,
                months: 12,
            },
        }),
    );
    assert!(fx_usdc.contains(&Effect::Refused {
        item: 0,
        why: Refusal::NotAllowed,
    }));

    // Partial unstake amount mismatch on an expired VE lock refuses with BadParam, while
    // amount == 0 withdraws the full expired lock cleanly.
    let treas_unlock = s.ve_locks[&(StakeToken::Mine, f.treas_id)].unlock_ms;
    let t_treas_exp = treas_unlock + s.params.epoch_ms;
    step(&mut s, t_treas_exp, vec![]);

    let nonce_bad = s.custody[&f.treas_id].next_nonce;
    let t_bp = s.time_ms + 1_000;
    assert_no_refusal(&step_tx(
        &mut s,
        t_bp,
        f.treas_signers[0],
        TxBody::Custody(Call::Propose {
            account: f.treas_id,
            slot: Slot::Main,
            nonce: nonce_bad,
            expires_ms: t_bp + MIN_PROPOSAL_MS,
            action: Action::Unstake {
                asset: AssetId::MINE,
                amount: 10_000 * MINE, // partial != 50_000 MINE
            },
        }),
    ));
    let pid_bp = s.custody[&f.treas_id].proposals[0]
        .as_ref()
        .unwrap()
        .id(f.treas_id, Slot::Main);
    for signer in &f.treas_signers[1..4] {
        let t_a = s.time_ms + 1_000;
        assert_no_refusal(&step_tx(
            &mut s,
            t_a,
            *signer,
            TxBody::Custody(Call::Approve(pid_bp)),
        ));
    }
    let t_exec_bp = s.time_ms + 1_000;
    let fx_bp = step_tx(
        &mut s,
        t_exec_bp,
        f.treas_signers[0],
        TxBody::Custody(Call::Execute(pid_bp)),
    );
    assert!(fx_bp.contains(&Effect::Refused {
        item: 0,
        why: Refusal::BadParam,
    }));

    // Expire slot 0 and withdraw full lock using amount == 0 shorthand.
    step(&mut s, t_bp + MIN_PROPOSAL_MS + 1_000, vec![]);
    exec_custody_main(
        &mut s,
        f.treas_id,
        &f.treas_signers,
        4,
        Action::Unstake {
            asset: AssetId::MINE,
            amount: 0,
        },
        0,
    );
    assert!(!s.ve_locks.contains_key(&(StakeToken::Mine, f.treas_id)));
    assert_eq!(s.accounts[&f.treas_id].mine, 50_000 * MINE);
    assert_eq!(total_mine(&s), issued_mine(&s));
    check_state(&s).expect("final invariants must hold");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn prop_real_magnitude_investor_custody_vemine_conservation(
        stake_thousands in 10u128..=10_000u128, // 10k..10M MINE = 1e22..1e25 wei
        fee_hundreds in 1u128..=1_000u128,      // 100..100k MINE = 1e20..1e23 wei
        months in 1u8..=60u8,
    ) {
        let (mut s, f) = build_d489_state(1_000_000 * MINE, true);
        let miner = u(1);
        mine_epochs(&mut s, miner, 6);

        let stake_wei = stake_thousands * 1_000 * MINE;
        let fee_wei = fee_hundreds * 100 * MINE;
        prop_assert!(s.accounts[&f.inv_id].mine >= stake_wei);

        exec_custody_main(
            &mut s,
            f.inv_id,
            &f.inv_signers,
            3,
            Action::Stake {
                asset: AssetId::MINE,
                amount: stake_wei,
                months,
            },
            0,
        );
        inject_protocol_fee(&mut s, miner, StakeToken::Mine, fee_wei);

        // Advance past warmup (72 ep) + stream (1,008 ep) + full lock duration.
        let lock_end = s.ve_locks[&(StakeToken::Mine, f.inv_id)].unlock_ms;
        let stream_end = s.time_ms
            + (s.params.ve_warmup_epochs + s.params.ve_stream_epochs + 20) * s.params.epoch_ms;
        let claim_at = stream_end.min(lock_end.saturating_sub(s.params.epoch_ms));
        if claim_at > s.time_ms && claim_at < lock_end {
            step(&mut s, claim_at, vec![]);
            if pending_claimable(&s, StakeToken::Mine, f.inv_id) > 0 {
                exec_custody_main(
                    &mut s,
                    f.inv_id,
                    &f.inv_signers,
                    3,
                    Action::ClaimFees {
                        asset: AssetId::MINE,
                    },
                    0,
                );
            }
        }

        // Advance past expiry and withdraw.
        let wd_at = lock_end.max(stream_end) + s.params.epoch_ms;
        step(&mut s, wd_at, vec![]);
        exec_custody_main(
            &mut s,
            f.inv_id,
            &f.inv_signers,
            3,
            Action::Unstake {
                asset: AssetId::MINE,
                amount: stake_wei,
            },
            0,
        );

        prop_assert!(!s.ve_locks.contains_key(&(StakeToken::Mine, f.inv_id)));
        prop_assert_eq!(total_mine(&s), issued_mine(&s));
        prop_assert!(check_state(&s).is_ok());
    }
}
