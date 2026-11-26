//! Custody rule coverage through ordered kernel block inputs.

use mine_kernel::custody::{
    Action, Call, Config, GenesisCustody, Policy, ProposalId, Quorum, Slot, MIN_PROPOSAL_MS,
    RECOVERY_DELAY_MS, ROTATE_DELAY_MS,
};
use mine_kernel::{
    apply_in_place, Account, AccountId, Asset, AssetId, BlockInputs, Effect, Item, MinerShare,
    MiningClose, Params, ProjectKeys, Refusal, RuleAccount, State, Tx, TxBody, MINE,
};
use proptest::prelude::*;

fn key(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn quorum_of(threshold: u8, signers: &[u8]) -> Quorum {
    Quorum {
        threshold,
        signers: signers.iter().copied().map(key).collect(),
    }
}

fn config(main: Quorum, policy: Policy) -> Config {
    Config {
        main,
        policy,
        salt: [42; 32],
    }
}

fn state(config: Config) -> (State, AccountId) {
    let params = Params::settled(
        ProjectKeys {
            treasury: key(100),
            faucet_operator: key(101),
            bots: vec![],
            fleet: vec![],
        },
        1_000_000,
    );
    let account = config.address();
    let mut s = State::genesis(params).unwrap();
    s.install_genesis_custody(&GenesisCustody {
        investors: Some(config),
        ..GenesisCustody::default()
    })
    .unwrap();
    for n in 1..=25 {
        s.accounts.insert(key(n), Account::default());
    }
    (s, account)
}

fn transact(
    s: &mut State,
    actor: AccountId,
    body: TxBody,
    at: u64,
) -> Result<Vec<Effect>, Refusal> {
    let nonce = s.accounts.get(&actor).map_or(0, |a| a.nonce);
    let input = BlockInputs {
        height: s.height + 1,
        time_ms: at,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Tx(Tx {
            signer: actor,
            nonce,
            body,
        })],
    };
    let effects = apply_in_place(s, &input);
    if let Some(why) = effects.iter().find_map(|effect| match effect {
        Effect::BlockRefused(why) | Effect::Refused { why, .. } => Some(*why),
        _ => None,
    }) {
        return Err(why);
    }
    Ok(effects)
}

fn send(s: &mut State, actor: u8, call: Call, at: u64) -> Result<Vec<Effect>, Refusal> {
    transact(s, key(actor), TxBody::Custody(call), at)
}

fn propose(account: AccountId, slot: Slot, nonce: u64, expires_ms: u64, action: Action) -> Call {
    Call::Propose {
        account,
        slot,
        nonce,
        expires_ms,
        action,
    }
}

fn pending(s: &State, account: AccountId, slot: Slot) -> ProposalId {
    s.custody[&account].proposals[slot as usize]
        .as_ref()
        .unwrap()
        .id(account, slot)
}

#[test]
fn custody_bounds_and_distinct_votes() {
    let (mut s, _) = state(config(quorum_of(1, &[1]), Policy::default()));
    let at = s.time_ms + 1;
    for bad in [
        quorum_of(0, &[1]),
        quorum_of(2, &[1]),
        quorum_of(1, &[1, 1]),
        quorum_of(1, &(1..=17).collect::<Vec<_>>()),
    ] {
        assert_eq!(
            send(&mut s, 18, Call::Create(config(bad, Policy::default())), at),
            Err(Refusal::CustodyConfig)
        );
    }
    let c = config(
        quorum_of(16, &(1..=16).collect::<Vec<_>>()),
        Policy::default(),
    );
    let account = c.address();
    send(&mut s, 18, Call::Create(c), at).unwrap();
    // Main-slot Rotate requires mandatory 48h ROTATE_DELAY_MS + [MIN_PROPOSAL_MS, MAX_PROPOSAL_MS].
    let rot_exp = at + ROTATE_DELAY_MS + MIN_PROPOSAL_MS;
    send(
        &mut s,
        1,
        propose(
            account,
            Slot::Main,
            0,
            rot_exp,
            Action::Rotate(quorum_of(1, &[1])),
        ),
        at,
    )
    .unwrap();
    let id = pending(&s, account, Slot::Main);
    let wrong = ProposalId {
        digest: [0; 32],
        ..id
    };
    assert_eq!(
        send(&mut s, 2, Call::Approve(wrong), at),
        Err(Refusal::CustodyProposal)
    );
    assert_eq!(
        send(&mut s, 1, Call::Approve(id), at),
        Err(Refusal::CustodyProposal)
    );
    for n in 2..16 {
        send(&mut s, n, Call::Approve(id), at).unwrap();
    }
    assert_eq!(
        send(&mut s, 17, Call::Approve(id), at),
        Err(Refusal::NotAllowed)
    );
    assert_eq!(
        send(&mut s, 1, Call::Execute(id), at),
        Err(Refusal::CustodyNotReady)
    );
    send(&mut s, 16, Call::Approve(id), at).unwrap();
    // Cannot execute before the mandatory 48h Rotate timelock elapses.
    assert_eq!(
        send(&mut s, 1, Call::Execute(id), at + ROTATE_DELAY_MS - 1),
        Err(Refusal::CustodyNotReady)
    );
    send(&mut s, 1, Call::Execute(id), at + ROTATE_DELAY_MS).unwrap();
    assert_eq!(s.custody[&account].config.main, quorum_of(1, &[1]));
    assert_eq!(
        send(&mut s, 1, Call::Execute(id), at + ROTATE_DELAY_MS),
        Err(Refusal::CustodyProposal)
    );
}

#[test]
fn custody_delay_spend_allowlist_and_expiry() {
    let (mut s, account) = state(config(
        quorum_of(1, &[1]),
        Policy {
            timelock: Some((5, 100)),
            epoch_limit: Some(10),
            destinations: vec![key(2)],
            ..Policy::default()
        },
    ));
    let effects = finalize_mining(&mut s, 1);
    assert!(effects.iter().any(|e| matches!(e, Effect::Mined { .. })));
    assert!(s.accounts[&account].mine >= 11);
    let at = s.time_ms + 10;
    assert_eq!(
        send(
            &mut s,
            1,
            propose(
                account,
                Slot::Main,
                0,
                at + MIN_PROPOSAL_MS,
                Action::Transfer {
                    asset: AssetId::MINE,
                    to: key(3),
                    amount: 1,
                }
            ),
            at
        ),
        Err(Refusal::NotAllowed)
    );
    send(
        &mut s,
        1,
        propose(
            account,
            Slot::Main,
            0,
            at + 100 + MIN_PROPOSAL_MS,
            Action::Transfer {
                asset: AssetId::MINE,
                to: key(2),
                amount: 6,
            },
        ),
        at,
    )
    .unwrap();
    let first = pending(&s, account, Slot::Main);
    assert_eq!(
        send(&mut s, 1, Call::Execute(first), at + 99),
        Err(Refusal::CustodyNotReady)
    );
    send(&mut s, 1, Call::Execute(first), at + 100).unwrap();
    let second_exp = at + 100 + MIN_PROPOSAL_MS;
    send(
        &mut s,
        1,
        propose(
            account,
            Slot::Main,
            1,
            second_exp,
            Action::Transfer {
                asset: AssetId::MINE,
                to: key(2),
                amount: 5,
            },
        ),
        at + 100,
    )
    .unwrap();
    let second = pending(&s, account, Slot::Main);
    assert_eq!(
        send(&mut s, 1, Call::Execute(second), at + 100),
        Err(Refusal::OverLimit)
    );
    assert_eq!(
        send(&mut s, 1, Call::Execute(second), second_exp),
        Err(Refusal::CustodyProposal)
    );
    let next_epoch = s.params.genesis_ms + (s.epoch + 1) * s.params.epoch_ms;
    send(
        &mut s,
        1,
        propose(
            account,
            Slot::Main,
            2,
            next_epoch + MIN_PROPOSAL_MS,
            Action::Transfer {
                asset: AssetId::MINE,
                to: key(2),
                amount: 5,
            },
        ),
        next_epoch,
    )
    .unwrap();
    let third = pending(&s, account, Slot::Main);
    send(&mut s, 1, Call::Execute(third), next_epoch).unwrap();
    assert_eq!(s.accounts[&key(2)].mine, 11);
}

#[test]
fn custody_guardian_wait_and_main_veto_follow_block_order() {
    let (mut s, account) = state(config(
        quorum_of(2, &[1, 2]),
        Policy {
            guardians: Some(quorum_of(1, &[3])),
            ..Policy::default()
        },
    ));
    let at = s.time_ms + 1;
    let ready = at + RECOVERY_DELAY_MS;
    send(
        &mut s,
        3,
        propose(
            account,
            Slot::Recovery,
            0,
            ready + MIN_PROPOSAL_MS,
            Action::Rotate(quorum_of(1, &[4])),
        ),
        at,
    )
    .unwrap();
    let id = pending(&s, account, Slot::Recovery);
    assert_eq!(
        send(&mut s, 3, Call::Execute(id), ready - 1),
        Err(Refusal::CustodyNotReady)
    );
    send(&mut s, 1, Call::Cancel(id), ready).unwrap();
    let mut execution_first = s.clone();
    send(&mut s, 2, Call::Cancel(id), ready).unwrap();
    assert_eq!(
        send(&mut s, 3, Call::Execute(id), ready),
        Err(Refusal::CustodyProposal)
    );
    send(&mut execution_first, 3, Call::Execute(id), ready).unwrap();
    assert_eq!(
        send(&mut execution_first, 2, Call::Cancel(id), ready),
        Err(Refusal::CustodyProposal)
    );
    assert_eq!(
        execution_first.custody[&account].config.main,
        quorum_of(1, &[4])
    );
}

fn finalize_mining(s: &mut State, minutes: u64) -> Vec<Effect> {
    let at = s.params.genesis_ms + s.params.credit_after_epochs * s.params.epoch_ms;
    let minutes = minutes & (u64::MAX >> (64 - s.params.minutes.clamp(1, 64)));
    let shares = if minutes == 0 {
        vec![]
    } else {
        vec![MinerShare {
            account: key(3),
            minutes,
        }]
    };
    let close = BlockInputs {
        height: s.height + 1,
        time_ms: at,
        beacon: None,
        seed: [0; 32],
        items: vec![Item::Mining(MiningClose { epoch: 0, shares })],
    };
    apply_in_place(s, &close)
}

proptest! {
    #[test]
    fn custody_cannot_move_unreleased_mine(minutes in 0u64..=u64::MAX, overspend in 1u128..=MINE, path in 0u8..4) {
        let (mut s, account) = state(config(quorum_of(1, &[1]), Policy::default()));
        let effects = finalize_mining(&mut s, minutes);
        let at = s.time_ms;
        prop_assert!(effects.iter().any(|e| matches!(e, Effect::Mined { .. })), "mining epoch must finalize");
        let released = mine_kernel::num::mul_div(
            s.params.investors_mine,
            s.supply.mined,
            s.params.effective_mined_cap(),
        );
        let locked = s.rule_balance(RuleAccount::Investors);
        prop_assert_eq!(released, s.accounts[&account].mine);
        prop_assert_eq!(released + locked, s.params.investors_mine);
        prop_assert_eq!(s.rule_balance(RuleAccount::InvestorsVested), 0);
        let amount = released + overspend;
        let refusal = match path {
            0 => {
                send(&mut s, 1, propose(account, Slot::Main, 0, at + MIN_PROPOSAL_MS, Action::Transfer { asset: AssetId::MINE, to: key(2), amount }), at).unwrap();
                let id = pending(&s, account, Slot::Main);
                send(&mut s, 1, Call::Execute(id), at)
            }
            1 => transact(&mut s, account, TxBody::Transfer { to: key(2), asset: Asset::Mine, amount, tag: 0 }, at),
            2 => transact(&mut s, account, TxBody::Stake { amount, months: 0 }, at),
            _ => transact(&mut s, account, TxBody::Delegate { key: key(2), budget: amount, expires_epoch: 9, agent_bps: 0 }, at),
        };
        prop_assert!(refusal.is_err());
        prop_assert_eq!(s.accounts[&account].mine, released);
        prop_assert_eq!(s.rule_balance(RuleAccount::Investors), locked);
    }
}
