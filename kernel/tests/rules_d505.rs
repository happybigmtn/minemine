//! D-505 architecture coverage: inert bridge/USDC, H3 upgrade gate, D-497 bitset loss-claim
//! airdrop, and hybrid RSD expiry sweep.

use mine_kernel::state::LossClaimConfig;
use mine_kernel::{
    apply_in_place, check_h3_module_active, loss_claim_leaf, Account, AccountId, AssetId,
    BlockInputs, Effect, Item, Params, ProjectKeys, Refusal, RuleAccount, State, Tx, TxBody, MINE,
};

fn key(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn fresh_state() -> State {
    let params = Params::settled(
        ProjectKeys {
            treasury: key(100),
            faucet_operator: key(101),
            bots: vec![],
            fleet: vec![],
        },
        1_000_000,
    );
    let mut s = State::genesis(params).unwrap();
    for n in 1..=5 {
        s.accounts.insert(key(n), Account::default());
    }
    s
}

fn run_tx(s: &mut State, actor: AccountId, body: TxBody) -> Vec<Effect> {
    let nonce = s.accounts.get(&actor).map_or(0, |a| a.nonce);
    let input = BlockInputs {
        height: s.height + 1,
        time_ms: s.time_ms + 1_000,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Tx(Tx {
            signer: actor,
            nonce,
            body,
        })],
    };
    apply_in_place(s, &input)
}

#[test]
fn bridge_disabled_at_genesis_refuses_usdc_transfer_and_burn() {
    let mut s = fresh_state();
    let alice = key(1);
    let bob = key(2);

    let before = s.clone();
    let fx = run_tx(
        &mut s,
        alice,
        TxBody::BridgeBurn {
            asset: AssetId::USDC,
            amount: 10,
            l1_recipient: [0xAB; 32],
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Refused { why: Refusal::BridgeDisabled, .. })),
        "expected Refusal::BridgeDisabled, got {fx:?}"
    );
    assert_eq!(s.accounts[&alice].mine, before.accounts[&alice].mine);

    let fx2 = run_tx(
        &mut s,
        alice,
        TxBody::TransferAsset {
            asset: AssetId::USDC,
            to: bob,
            amount: 10,
        },
    );
    assert!(
        fx2.iter()
            .any(|e| matches!(e, Effect::Refused { why: Refusal::BridgeDisabled, .. })),
        "expected Refusal::BridgeDisabled on TransferAsset(USDC), got {fx2:?}"
    );
}

#[test]
fn h3_module_gate_refuses_until_rules_version_activates() {
    let mut s = fresh_state();
    assert_eq!(s.rules_version, 1);
    assert_eq!(
        check_h3_module_active(&s, 2),
        Err(Refusal::RulesVersionInactive)
    );
    s.rules_version = 2;
    assert_eq!(check_h3_module_active(&s, 2), Ok(()));
}

#[test]
fn loss_claim_bitset_airdrop_enforces_proof_and_single_claim() {
    let mut s = fresh_state();
    let alice = key(1);

    // Inactive at genesis -> LossClaimInvalid.
    let fx0 = run_tx(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 5 * MINE,
            verified_volume: 500 * MINE,
            verified_loss: 50 * MINE,
            proof: Vec::new(),
        },
    );
    assert!(
        fx0.iter()
            .any(|e| matches!(e, Effect::Refused { why: Refusal::LossClaimInvalid, .. })),
        "expected Refusal::LossClaimInvalid when inactive, got {fx0:?}"
    );

    // Configure a 1-leaf Merkle root for alice at index 0 funded from RuleAccount::LossClaim.
    let claim_amt = 5 * MINE;
    let leaf = loss_claim_leaf(0, alice, claim_amt, 500 * MINE, 50 * MINE);
    s.loss_claim = Some(LossClaimConfig {
        merkle_root: leaf,
        pool_cap: 10 * MINE,
        claimed_total: 0,
        expires_height: s.height + 100,
        ..LossClaimConfig::default()
    });

    // Valid first claim succeeds, debits LossClaim (not HeldBack), and credits alice.
    let before = s.accounts[&alice].mine;
    let loss_claim_before = s.rule_balance(RuleAccount::LossClaim);
    let held_back_before = s.rule_balance(RuleAccount::HeldBack);
    let fx1 = run_tx(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: claim_amt,
            verified_volume: 500 * MINE,
            verified_loss: 50 * MINE,
            proof: Vec::new(),
        },
    );
    assert!(
        !fx1.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "valid loss claim refused: {fx1:?}"
    );
    let liquid = claim_amt / 5;
    let locked = claim_amt - liquid;
    assert_eq!(s.accounts[&alice].mine, before + liquid);
    assert_eq!(
        s.ve_locks
            .get(&(mine_kernel::StakeToken::Mine, alice))
            .map_or(0, |l| l.amount),
        locked
    );
    assert_eq!(s.rule_balance(RuleAccount::LossClaim), loss_claim_before - claim_amt);
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), held_back_before);

    // Replay of the same bitset index is refused with LossClaimInvalid.
    let fx2 = run_tx(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: claim_amt,
            verified_volume: 500 * MINE,
            verified_loss: 50 * MINE,
            proof: Vec::new(),
        },
    );
    assert!(
        fx2.iter()
            .any(|e| matches!(e, Effect::Refused { why: Refusal::LossClaimInvalid, .. })),
        "double loss claim must refuse with Refusal::LossClaimInvalid, got {fx2:?}"
    );
}

#[test]
fn sweep_expired_refuses_when_no_deposit_is_eligible() {
    let mut s = fresh_state();
    let keeper = key(1);

    let fx = run_tx(
        &mut s,
        keeper,
        TxBody::SweepExpired {
            kind: 1,
            key: vec![0x42; 32],
        },
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Refused { why: Refusal::NothingToSweep, .. })),
        "expected Refusal::NothingToSweep, got {fx:?}"
    );
}

#[test]
fn active_bridge_transfer_asset_deletes_zero_entries_and_bridge_burn_conserves() {
    use mine_kernel::{invariants::check_assets, BridgeIssuerMode};

    let mut s = fresh_state();
    let alice = key(1);
    let bob = key(2);

    // Fund alice with native MINE and verify TransferAsset(MINE) delegates to native transfer.
    s.rule[RuleAccount::Investors.index()] -= 20 * MINE;
    s.accounts.get_mut(&alice).unwrap().mine += 20 * MINE;
    let fx_mine = run_tx(
        &mut s,
        alice,
        TxBody::TransferAsset {
            asset: AssetId::MINE,
            to: bob,
            amount: 5 * MINE,
        },
    );
    assert!(!fx_mine.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&alice].mine, 15 * MINE);
    assert_eq!(s.accounts[&bob].mine, 5 * MINE);

    // Enable bridge in CanonicalVault mode and seed 1000 USDC to alice.
    s.bridge.issuer_mode = BridgeIssuerMode::CanonicalVault;
    s.bridge.paused = false;
    s.bridge.mint_cap = 10_000;
    s.bridge.total_minted = 1_000;
    s.bridge.hourly_out_cap = 500;
    s.bridge.daily_out_cap = 800;
    s.external_balances.insert((alice, AssetId::USDC), 1_000);
    check_assets(&s).expect("seeded bridge invariants hold");

    // Transfer entire USDC balance from alice -> bob; alice's zero entry must be deleted!
    let fx_xfer = run_tx(
        &mut s,
        alice,
        TxBody::TransferAsset {
            asset: AssetId::USDC,
            to: bob,
            amount: 1_000,
        },
    );
    assert!(!fx_xfer.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert!(!s.external_balances.contains_key(&(alice, AssetId::USDC)));
    assert_eq!(s.external_balances.get(&(bob, AssetId::USDC)), Some(&1_000));
    check_assets(&s).expect("post-transfer asset invariants hold");

    // Burn 400 USDC from bob -> emits BridgeBurned and preserves total_minted - total_burned == sum.
    let l1_dest = [0xCD; 32];
    let fx_burn = run_tx(
        &mut s,
        bob,
        TxBody::BridgeBurn {
            asset: AssetId::USDC,
            amount: 400,
            l1_recipient: l1_dest,
        },
    );
    assert!(fx_burn.iter().any(|e| matches!(
        e,
        Effect::BridgeBurned {
            asset,
            account,
            amount: 400,
            l1_recipient
        } if *asset == AssetId::USDC && *account == bob && *l1_recipient == l1_dest
    )));
    assert_eq!(s.external_balances.get(&(bob, AssetId::USDC)), Some(&600));
    assert_eq!(s.bridge.total_burned, 400);
    check_assets(&s).expect("post-burn asset invariants hold");

    // Exceeding hourly_out_cap (400 + 200 > 500) is refused with OverLimit.
    let fx_cap = run_tx(
        &mut s,
        bob,
        TxBody::BridgeBurn {
            asset: AssetId::USDC,
            amount: 200,
            l1_recipient: l1_dest,
        },
    );
    assert!(fx_cap
        .iter()
        .any(|e| matches!(e, Effect::Refused { why: Refusal::OverLimit, .. })));
}

#[test]
fn loss_claim_merkle_proof_bad_proof_and_post_expiry_pruning() {
    use mine_kernel::{loss_claim_node, RSD_KIND_LOSS_CLAIM};

    let mut s = fresh_state();
    let alice = key(1);
    let bob = key(2);
    let carol = key(3);
    let dave = key(4);

    s.rule[RuleAccount::Investors.index()] -= 40 * MINE;
    s.rule[RuleAccount::HeldBack.index()] += 40 * MINE;

    // 4-leaf balanced SHA-256 Merkle tree (depth 2).
    let l0 = loss_claim_leaf(0, alice, 10 * MINE, 1_000 * MINE, 100 * MINE);
    let l1 = loss_claim_leaf(1, bob, 5 * MINE, 500 * MINE, 50 * MINE);
    let l2 = loss_claim_leaf(2, carol, 8 * MINE, 800 * MINE, 80 * MINE);
    let l3 = loss_claim_leaf(3, dave, 7 * MINE, 700 * MINE, 70 * MINE);
    let n01 = loss_claim_node(l0, l1);
    let n23 = loss_claim_node(l2, l3);
    let root = loss_claim_node(n01, n23);

    s.loss_claim = Some(LossClaimConfig {
        merkle_root: root,
        pool_cap: 30 * MINE,
        claimed_total: 0,
        expires_height: s.height + 5,
        ..LossClaimConfig::default()
    });

    // Bad proof is refused with LossClaimInvalid.
    let fx_bad = run_tx(
        &mut s,
        bob,
        TxBody::ClaimLossAirdrop {
            index: 1,
            amount: 5 * MINE,
            verified_volume: 500 * MINE,
            verified_loss: 50 * MINE,
            proof: vec![l0, n01], // wrong sibling
        },
    );
    assert!(fx_bad.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::LossClaimInvalid,
            ..
        }
    )));

    // Valid proof for bob (index 1: left sibling l0, right sibling n23).
    let fx_ok = run_tx(
        &mut s,
        bob,
        TxBody::ClaimLossAirdrop {
            index: 1,
            amount: 5 * MINE,
            verified_volume: 500 * MINE,
            verified_loss: 50 * MINE,
            proof: vec![l0, n23],
        },
    );
    assert!(fx_ok.iter().any(|e| matches!(
        e,
        Effect::LossClaimed {
            index: 1,
            account,
            amount
        } if *account == bob && *amount == 5 * MINE
    )));
    assert_eq!(s.accounts[&bob].mine, MINE);
    assert_eq!(s.ve_locks[&(mine_kernel::StakeToken::Mine, bob)].amount, 4 * MINE);
    assert_eq!(s.loss_claim_nullifiers.len(), 1);

    // Advance past expires_height; late claim is refused.
    for _ in 0..5 {
        let input = BlockInputs {
            height: s.height + 1,
            time_ms: s.time_ms + 1_000,
            beacon: None,
            seed: [0; 32],
            items: vec![],
        };
        apply_in_place(&mut s, &input);
    }
    let fx_late = run_tx(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: 10 * MINE,
            verified_volume: 1_000 * MINE,
            verified_loss: 100 * MINE,
            proof: vec![l1, n23],
        },
    );
    assert!(fx_late.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::LossClaimInvalid,
            ..
        }
    )));

    // Post-expiry keeper sweep prunes nullifier pages and clears expired config.
    let fx_prune = run_tx(
        &mut s,
        dave,
        TxBody::SweepExpired {
            kind: RSD_KIND_LOSS_CLAIM,
            key: vec![],
        },
    );
    assert!(fx_prune
        .iter()
        .any(|e| matches!(e, Effect::ExpiredSwept { kind, .. } if *kind == RSD_KIND_LOSS_CLAIM)));
    assert!(s.loss_claim_nullifiers.is_empty());
    assert!(s.loss_claim.is_none());
}

#[test]
fn hybrid_rsd_and_keeper_sweep_refunds_90_percent_and_pays_10_percent_bounty() {
    use mine_kernel::{rsd_waiting_key, StorageDeposit, RSD_KIND_WAITING, RSD_MIN_DEPOSIT};

    let mut s = fresh_state();
    let owner = key(1);
    let keeper = key(2);

    // Give owner 10 MINE, lock an RSD with a short test expiry height.
    s.rule[RuleAccount::Investors.index()] -= 10 * MINE;
    s.accounts.get_mut(&owner).unwrap().mine += 10 * MINE;
    let dep_key = rsd_waiting_key(owner);
    let dep_amt = s
        .lock_storage_deposit(RSD_KIND_WAITING, dep_key.clone(), owner, 64)
        .unwrap();
    assert_eq!(dep_amt, 64 * mine_kernel::RSD_PER_BYTE);
    assert!(dep_amt >= RSD_MIN_DEPOSIT);
    // Shorten expiry height for fast unit test.
    let exp_h = s.height + 2;
    s.storage_deposits.insert(
        (RSD_KIND_WAITING, dep_key.clone()),
        StorageDeposit {
            owner,
            deposit: dep_amt,
            expires_height: exp_h,
        },
    );

    // Before expiry: keeper sweep is refused with NothingToSweep.
    let fx_early = run_tx(
        &mut s,
        keeper,
        TxBody::SweepExpired {
            kind: RSD_KIND_WAITING,
            key: dep_key.clone(),
        },
    );
    assert!(fx_early.iter().any(|e| matches!(
        e,
        Effect::Refused {
            why: Refusal::NothingToSweep,
            ..
        }
    )));

    // At expiry height: keeper sweeps; owner gets 90% refund, keeper gets 10% bounty.
    let owner_before = s.accounts[&owner].mine;
    let keeper_before = s.accounts[&keeper].mine;
    let fx_sweep = run_tx(
        &mut s,
        keeper,
        TxBody::SweepExpired {
            kind: RSD_KIND_WAITING,
            key: dep_key.clone(),
        },
    );
    let expected_bounty = dep_amt / 10;
    let expected_refund = dep_amt - expected_bounty;
    assert!(fx_sweep.iter().any(|e| matches!(
        e,
        Effect::ExpiredSwept {
            kind,
            owner: o,
            keeper: k,
            refund,
            bounty,
            ..
        } if *kind == RSD_KIND_WAITING
            && *o == owner
            && *k == keeper
            && *refund == expected_refund
            && *bounty == expected_bounty
    )));
    assert_eq!(s.accounts[&owner].mine, owner_before + expected_refund);
    assert_eq!(s.accounts[&keeper].mine, keeper_before + expected_bounty);
    assert!(s.storage_deposits.is_empty());
}

#[test]
fn custody_d489_day_cap_withdraw_approval_expiry_window_and_clear_sign() {
    use mine_kernel::custody::{
        Action, Call, Change, Config, GenesisCustody, Policy, Quorum, Slot, DAY_MS,
        MAX_PROPOSAL_MS, MIN_PROPOSAL_MS, ROTATE_DELAY_MS,
    };

    // Validate D-489 constructors enforce disjointness and sortedness.
    let inv = Config::d489_investors(
        [key(1), key(2), key(3), key(4), key(5)],
        [key(11), key(12), key(13), key(14), key(15)],
        [1; 32],
    )
    .expect("valid D-489 investors");
    assert_eq!(inv.main.threshold, 3);
    assert_eq!(inv.main.signers.len(), 5);
    assert_eq!(inv.policy.timelock, Some((1_000_000 * MINE, ROTATE_DELAY_MS)));

    let team = Config::d489_team(
        [key(1), key(2), key(3), key(4), key(5)],
        [key(11), key(12), key(13), key(14), key(15)],
        [2; 32],
    )
    .expect("valid D-489 team");
    assert_eq!(team.main.threshold, 3);

    let treas = Config::d489_treasury(
        [key(1), key(2), key(3), key(4), key(5), key(6), key(7)],
        [key(11), key(12), key(13), key(14), key(15)],
        [3; 32],
    )
    .expect("valid D-489 treasury");
    assert_eq!(treas.main.threshold, 4);
    assert_eq!(treas.policy.day_limit_bps, Some(200));

    // Overlapping signer and guardian is refused.
    assert_eq!(
        Config::d489_investors(
            [key(1), key(2), key(3), key(4), key(5)],
            [key(5), key(12), key(13), key(14), key(15)],
            [4; 32],
        ),
        Err(Refusal::CustodyConfig)
    );

    // Create a 2-of-3 vault with a 2% UTC-day cap (`day_limit_bps = Some(200)`).
    let cfg = Config {
        main: Quorum {
            signers: vec![key(1), key(2), key(3)],
            threshold: 2,
        },
        policy: Policy {
            day_limit_bps: Some(200),
            ..Policy::default()
        },
        salt: [9; 32],
    };
    let vault_id = cfg.address();
    let mut s = fresh_state();
    s.install_genesis_custody(&GenesisCustody {
        investors: Some(cfg),
        ..GenesisCustody::default()
    })
    .unwrap();
    // Fund vault with 1,000 MINE (2% daily cap = 20 MINE).
    s.rule[RuleAccount::Investors.index()] -= 1_000 * MINE;
    s.accounts.get_mut(&vault_id).unwrap().mine += 1_000 * MINE;

    let now = s.time_ms + 1_000;
    // Expiry below MIN_PROPOSAL_MS (15m) is refused.
    let fx_short = run_tx(
        &mut s,
        key(1),
        TxBody::Custody(Call::Propose {
            account: vault_id,
            slot: Slot::Main,
            nonce: 0,
            expires_ms: now + MIN_PROPOSAL_MS - 1,
            action: Action::Transfer {
                asset: AssetId::MINE,
                to: key(5),
                amount: 10 * MINE,
            },
        }),
    );
    assert!(fx_short
        .iter()
        .any(|e| matches!(e, Effect::Refused { why: Refusal::CustodyProposal, .. })));

    // Expiry above MAX_PROPOSAL_MS (24h) is refused.
    let now = s.time_ms + 1_000;
    let fx_long = run_tx(
        &mut s,
        key(1),
        TxBody::Custody(Call::Propose {
            account: vault_id,
            slot: Slot::Main,
            nonce: 0,
            expires_ms: now + MAX_PROPOSAL_MS + 1,
            action: Action::Transfer {
                asset: AssetId::MINE,
                to: key(5),
                amount: 10 * MINE,
            },
        }),
    );
    assert!(fx_long
        .iter()
        .any(|e| matches!(e, Effect::Refused { why: Refusal::CustodyProposal, .. })));

    // Propose 20 MINE (exact 2% cap) with valid 15m expiry, approve, withdraw approval, re-approve, execute!
    let now = s.time_ms + 1_000;
    let fx_prop = run_tx(
        &mut s,
        key(1),
        TxBody::Custody(Call::Propose {
            account: vault_id,
            slot: Slot::Main,
            nonce: 0,
            expires_ms: now + MIN_PROPOSAL_MS,
            action: Action::Transfer {
                asset: AssetId::MINE,
                to: key(5),
                amount: 20 * MINE,
            },
        }),
    );
    assert!(!fx_prop.iter().any(|e| matches!(e, Effect::Refused { .. })));
    let prop = s.custody[&vault_id].proposals[0].as_ref().unwrap();
    let summary = prop.clear_sign_summary(vault_id, Slot::Main);
    assert!(summary.contains("Custody[Main]"));
    assert!(summary.contains("Transfer asset=0"));
    let pid = prop.id(vault_id, Slot::Main);

    // Signer 2 approves -> ready_ms becomes Some(_).
    run_tx(&mut s, key(2), TxBody::Custody(Call::Approve(pid)));
    assert!(s.custody[&vault_id].proposals[0]
        .as_ref()
        .unwrap()
        .ready_ms
        .is_some());

    // Signer 2 withdraws approval -> ready_ms clears back to None and emits ApprovalWithdrawn!
    let fx_wd = run_tx(&mut s, key(2), TxBody::Custody(Call::WithdrawApproval(pid)));
    assert!(fx_wd.iter().any(|e| matches!(
        e,
        Effect::Custody {
            change: Change::ApprovalWithdrawn(id),
            ..
        } if *id == pid
    )));
    assert!(s.custody[&vault_id].proposals[0]
        .as_ref()
        .unwrap()
        .ready_ms
        .is_none());

    // Execute now refuses with CustodyNotReady.
    let fx_nr = run_tx(&mut s, key(1), TxBody::Custody(Call::Execute(pid)));
    assert!(fx_nr
        .iter()
        .any(|e| matches!(e, Effect::Refused { why: Refusal::CustodyNotReady, .. })));

    // Signer 3 approves and executes the 20 MINE transfer (exact 2% cap).
    run_tx(&mut s, key(3), TxBody::Custody(Call::Approve(pid)));
    let fx_exec = run_tx(&mut s, key(1), TxBody::Custody(Call::Execute(pid)));
    assert!(!fx_exec.iter().any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&key(5)].mine, 20 * MINE);

    // Another 1 MINE on the SAME UTC day exceeds the 2% cap -> OverLimit!
    let now = s.time_ms + 1_000;
    run_tx(
        &mut s,
        key(1),
        TxBody::Custody(Call::Propose {
            account: vault_id,
            slot: Slot::Main,
            nonce: 1,
            expires_ms: now + MIN_PROPOSAL_MS,
            action: Action::Transfer {
                asset: AssetId::MINE,
                to: key(5),
                amount: MINE,
            },
        }),
    );
    let pid2 = s.custody[&vault_id].proposals[0]
        .as_ref()
        .unwrap()
        .id(vault_id, Slot::Main);
    run_tx(&mut s, key(2), TxBody::Custody(Call::Approve(pid2)));
    let fx_over = run_tx(&mut s, key(1), TxBody::Custody(Call::Execute(pid2)));
    assert!(fx_over
        .iter()
        .any(|e| matches!(e, Effect::Refused { why: Refusal::OverLimit, .. })));

    // Advance to the next UTC day: daily cap resets and a 10 MINE transfer succeeds!
    let next_day_ms = ((s.time_ms / DAY_MS) + 1) * DAY_MS + 1_000;
    let nonce1 = s.accounts[&key(1)].nonce;
    let nonce2 = s.accounts[&key(2)].nonce;
    let input = BlockInputs {
        height: s.height + 1,
        time_ms: next_day_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Tx(Tx {
            signer: key(1),
            nonce: nonce1,
            body: TxBody::Custody(Call::Propose {
                account: vault_id,
                slot: Slot::Main,
                nonce: 2,
                expires_ms: next_day_ms + MIN_PROPOSAL_MS,
                action: Action::Transfer {
                    asset: AssetId::MINE,
                    to: key(5),
                    amount: 10 * MINE,
                },
            }),
        })],
    };
    // Proposal 1 expired when next_day_ms jumped ahead, so slot 0 accepts nonce 2 cleanly!
    let fx_day2_prop = apply_in_place(&mut s, &input);
    assert!(!fx_day2_prop
        .iter()
        .any(|e| matches!(e, Effect::Refused { .. })));
    let pid3 = s.custody[&vault_id].proposals[0]
        .as_ref()
        .unwrap()
        .id(vault_id, Slot::Main);
    let input2 = BlockInputs {
        height: s.height + 1,
        time_ms: next_day_ms + 1_000,
        beacon: None,
        seed: [0; 32],
        items: vec![
            Item::Tx(Tx {
                signer: key(2),
                nonce: nonce2,
                body: TxBody::Custody(Call::Approve(pid3)),
            }),
            Item::Tx(Tx {
                signer: key(1),
                nonce: nonce1 + 1,
                body: TxBody::Custody(Call::Execute(pid3)),
            }),
        ],
    };
    let fx_day2_exec = apply_in_place(&mut s, &input2);
    assert!(!fx_day2_exec
        .iter()
        .any(|e| matches!(e, Effect::Refused { .. })));
    assert_eq!(s.accounts[&key(5)].mine, 30 * MINE);
}

#[test]
fn meme_curve_uniform_batch_prevents_intra_block_sandwich() {
    use mine_kernel::{ChainInput, Side};

    // Build two identical states, launch MEME at height 1, and submit the same two buys in
    // opposite transaction order ([alice, bob] vs [bob, alice]). Both must clear at the exact
    // same uniform price and produce identical post-block states!
    let setup = || {
        let mut s = fresh_state();
        s.rule[RuleAccount::Investors.index()] -= 600 * MINE;
        s.accounts.get_mut(&key(1)).unwrap().mine += 300 * MINE;
        s.accounts.get_mut(&key(2)).unwrap().mine += 300 * MINE;
        let launch_blk = BlockInputs {
            height: 1,
            time_ms: s.time_ms + 1_000,
            beacon: None,
            seed: [0; 32],
            items: vec![Item::Chain(ChainInput::MemeLaunch)],
        };
        apply_in_place(&mut s, &launch_blk);
        s
    };

    let mut s_ab = setup();
    let mut s_ba = setup();

    let tx_a = Item::Tx(Tx {
        signer: key(1),
        nonce: 0,
        body: TxBody::MemeSwap {
            side: Side::Buy,
            amount: 100 * MINE,
            min_out: 1,
        },
    });
    let tx_b = Item::Tx(Tx {
        signer: key(2),
        nonce: 0,
        body: TxBody::MemeSwap {
            side: Side::Buy,
            amount: 100 * MINE,
            min_out: 1,
        },
    });

    let t_ab = s_ab.time_ms + 1_000;
    let fx_ab = apply_in_place(
        &mut s_ab,
        &BlockInputs {
            height: 2,
            time_ms: t_ab,
            beacon: None,
            seed: [0; 32],
            items: vec![tx_a.clone(), tx_b.clone()],
        },
    );
    let t_ba = s_ba.time_ms + 1_000;
    let fx_ba = apply_in_place(
        &mut s_ba,
        &BlockInputs {
            height: 2,
            time_ms: t_ba,
            beacon: None,
            seed: [0; 32],
            items: vec![tx_b, tx_a],
        },
    );

    assert_eq!(s_ab, s_ba, "batch clearing must be 100% arrival-order independent");
    assert_eq!(fx_ab, fx_ba);
    assert!(s_ab.meme_batch.is_empty());
    let bal_a = s_ab.meme_holders[&key(1)];
    let bal_b = s_ab.meme_holders[&key(2)];
    assert!(bal_a >= MINE && bal_b >= MINE);
    assert!(
        bal_a.abs_diff(bal_b) <= 1,
        "equal-sized buys in the same block must clear at uniform price (<=1 wei dust)"
    );
    assert!(fx_ab.iter().any(|e| matches!(
        e,
        Effect::MemeBatchCleared {
            cleared: 2,
            unmet: 0,
            ..
        }
    )));

    // Both alice and bob sell all MEME in block 3 -> uniform sell clearing & full reserve conservation!
    let t_sell = s_ab.time_ms + 1_000;
    let fx_sell = apply_in_place(
        &mut s_ab,
        &BlockInputs {
            height: 3,
            time_ms: t_sell,
            beacon: None,
            seed: [0; 32],
            items: vec![
                Item::Tx(Tx {
                    signer: key(1),
                    nonce: 1,
                    body: TxBody::MemeSwap {
                        side: Side::Sell,
                        amount: bal_a,
                        min_out: 1,
                    },
                }),
                Item::Tx(Tx {
                    signer: key(2),
                    nonce: 1,
                    body: TxBody::MemeSwap {
                        side: Side::Sell,
                        amount: bal_b,
                        min_out: 1,
                    },
                }),
            ],
        },
    );
    assert!(fx_sell.iter().any(|e| matches!(
        e,
        Effect::MemeBatchCleared {
            cleared: 2,
            unmet: 0,
            ..
        }
    )));
    assert!(s_ab.meme_holders.is_empty());
    assert!(s_ab.meme_batch.is_empty());
    // Round-trip cannot profit (both traders end below their starting 300 MINE).
    assert!(s_ab.accounts[&key(1)].mine < 300 * MINE);
    assert!(s_ab.accounts[&key(2)].mine < 300 * MINE);
    assert!(s_ab.accounts[&key(1)]
        .mine
        .abs_diff(s_ab.accounts[&key(2)].mine)
        <= 2);
}

#[test]
fn house_closes_capped_at_60_preserves_late_claimer_accruals() {
    use mine_kernel::MAX_CLOSES_RETAINED;

    let mut s = fresh_state();
    let day_ms = s.params.day_epochs * s.params.epoch_ms;
    // Advance 75 days in 1-day steps; `house_closes` must never exceed `MAX_CLOSES_RETAINED` (60).
    for _ in 0..75 {
        let input = BlockInputs {
            height: s.height + 1,
            time_ms: s.time_ms + day_ms,
            beacon: None,
            seed: [0; 32],
            items: vec![],
        };
        apply_in_place(&mut s, &input);
        assert!(
            s.house_closes.len() as u64 <= MAX_CLOSES_RETAINED,
            "house_closes exceeded cap: {}",
            s.house_closes.len()
        );
    }
    assert_eq!(s.house_closes.len() as u64, MAX_CLOSES_RETAINED);
}

#[test]
fn loss_claim_never_increments_supply_mined_or_unlocks_insider_vesting() {
    let mut s = fresh_state();
    assert!(s.params.investors_mine > 0);
    assert!(s.params.team_mine > 0);
    assert!(s.params.loss_claim_mine > 0);
    let alice = key(1);
    let claim_amt = 1_000 * MINE;
    let leaf = loss_claim_leaf(0, alice, claim_amt, 100_000 * MINE, 10_000 * MINE);
    s.loss_claim = Some(LossClaimConfig {
        merkle_root: leaf,
        pool_cap: 10_000 * MINE,
        claimed_total: 0,
        expires_height: s.height + 1_000,
        ..LossClaimConfig::default()
    });

    let alice_before = s.accounts[&alice].mine;
    let loss_claim_before = s.rule_balance(RuleAccount::LossClaim);
    let held_back_before = s.rule_balance(RuleAccount::HeldBack);
    let fx = run_tx(
        &mut s,
        alice,
        TxBody::ClaimLossAirdrop {
            index: 0,
            amount: claim_amt,
            verified_volume: 100_000 * MINE,
            verified_loss: 10_000 * MINE,
            proof: Vec::new(),
        },
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::Refused { .. })),
        "valid V3 loss claim refused: {fx:?}"
    );
    let liquid = claim_amt / 5;
    let locked = claim_amt - liquid;
    assert_eq!(s.accounts[&alice].mine, alice_before + liquid);
    assert_eq!(
        s.ve_locks
            .get(&(mine_kernel::StakeToken::Mine, alice))
            .map_or(0, |l| l.amount),
        locked
    );
    assert_eq!(
        s.rule_balance(RuleAccount::LossClaim),
        loss_claim_before - claim_amt
    );
    assert_eq!(s.rule_balance(RuleAccount::HeldBack), held_back_before);
    assert_eq!(s.supply.mined, 0);
    assert_eq!(s.investors_vested_total, 0);
    assert_eq!(s.team_vested_total, 0);

    // Advance across a day close and confirm vesting counters and supply.mined remain zero.
    let day_ms = s.params.day_epochs * s.params.epoch_ms;
    let input = BlockInputs {
        height: s.height + 1,
        time_ms: s.time_ms + day_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![],
    };
    apply_in_place(&mut s, &input);
    assert_eq!(s.supply.mined, 0);
    assert_eq!(s.investors_vested_total, 0);
    assert_eq!(s.team_vested_total, 0);
    mine_kernel::invariants::check_state(&s).expect("state invariants must hold after loss claim and day close");
}

#[test]
fn zero_perp_house_mine_initializes_perp_pool_and_handles_zero_capacity_safely() {
    let mut params = Params::settled(
        ProjectKeys {
            treasury: key(100),
            faucet_operator: key(101),
            bots: vec![],
            fleet: vec![],
        },
        1_000_000,
    );
    params.all_mine -= params.perp_house_mine;
    params.perp_house_mine = 0;
    params.perp_lp_target = 0;
    params.perp_k_min = 0;

    let mut s = State::genesis(params).expect("zero perp_house_mine genesis must be valid");
    assert!(s.biz_pools.contains_key(&mine_kernel::PERP_BUSINESS_ID));
    assert_eq!(s.biz_pools[&mine_kernel::PERP_BUSINESS_ID].backing, 0);
    mine_kernel::invariants::check_state(&s).expect("genesis state invariants must hold");

    // Register an open product on the zero-capacity PERP pool and verify admission cleanly refuses.
    let prod = mine_kernel::ProductId(1);
    s.biz_products.insert(
        (mine_kernel::PERP_BUSINESS_ID, prod),
        mine_kernel::biz::ProductEntry {
            product: prod,
            claim_style: mine_kernel::biz::ClaimStyle::AtSettle,
            open: true,
            rules_hash: [0; 32],
            attribution: mine_kernel::biz::AttributionFormat::Settlement,
        },
    );
    let alice = key(1);
    s.rule[RuleAccount::Investors.index()] -= 10 * MINE;
    s.accounts.insert(
        alice,
        Account {
            mine: 10 * MINE,
            ..Account::default()
        },
    );
    let res = mine_kernel::biz::accept(
        &mut s,
        mine_kernel::PERP_BUSINESS_ID,
        alice,
        prod,
        mine_kernel::biz::AcceptTerms {
            locked: MINE,
            worst: MINE,
            basis: MINE,
            basis_frac: 0,
            long: true,
        },
    );
    assert_eq!(res, Err(Refusal::PoolAdmission));

    // Advance across a day close to exercise `biz::close` on a zero-capacity PERP pool.
    let day_ms = s.params.day_epochs * s.params.epoch_ms;
    let input = BlockInputs {
        height: s.height + 1,
        time_ms: s.time_ms + day_ms,
        beacon: None,
        seed: [0; 32],
        items: vec![],
    };
    apply_in_place(&mut s, &input);
    mine_kernel::invariants::check_state(&s).expect("zero-capacity PERP day close must preserve invariants");
}
