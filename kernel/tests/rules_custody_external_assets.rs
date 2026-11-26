//! D-489 treasury custody coverage for bridged external assets.

use mine_kernel::custody::{
    Action, Call, Config, GenesisCustody, ProposalId, Slot, MIN_PROPOSAL_MS, ROTATE_DELAY_MS,
};
use mine_kernel::invariants::{check_assets, check_block};
use mine_kernel::{
    apply, Account, AccountId, Amount, AssetId, BlockInputs, BridgeIssuerMode, Effect, Item,
    Params, ProjectKeys, Refusal, State, Tx, TxBody,
};

fn key(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn d489_treasury_state() -> (State, AccountId, [AccountId; 7]) {
    let signers = [
        key(51),
        key(52),
        key(53),
        key(54),
        key(55),
        key(56),
        key(57),
    ];
    let guardians = [key(61), key(62), key(63), key(64), key(65)];
    let config = Config::d489_treasury(signers, guardians, [3; 32])
        .expect("valid D-489 treasury config");
    let vault = config.address();
    let params = Params::settled(
        ProjectKeys {
            treasury: vault,
            faucet_operator: key(101),
            bots: vec![],
            fleet: vec![],
        },
        1_000_000,
    );
    let mut s = State::genesis(params).expect("settled genesis must succeed");
    s.install_genesis_custody(&GenesisCustody {
        treasury: Some(config),
        ..GenesisCustody::default()
    })
    .expect("install D-489 treasury custody");
    for signer in signers {
        s.accounts.insert(signer, Account::default());
    }
    (s, vault, signers)
}

fn seed_usdc(s: &mut State, vault: AccountId, balance: Amount) {
    s.bridge.issuer_mode = BridgeIssuerMode::CanonicalVault;
    s.bridge.paused = false;
    s.bridge.mint_cap = balance;
    s.bridge.total_minted = balance;
    s.external_balances.insert((vault, AssetId::USDC), balance);
    check_assets(s).expect("seeded bridge invariants hold");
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
    let before = s.clone();
    let (next, effects) = apply(s, &input);
    check_block(&before, &next, &effects).expect("block invariants must hold");
    *s = next;
    if let Some(why) = effects.iter().find_map(|effect| match effect {
        Effect::BlockRefused(why) | Effect::Refused { why, .. } => Some(*why),
        _ => None,
    }) {
        return Err(why);
    }
    Ok(effects)
}

fn send(
    s: &mut State,
    actor: AccountId,
    call: Call,
    at: u64,
) -> Result<Vec<Effect>, Refusal> {
    transact(s, actor, TxBody::Custody(call), at)
}

fn propose_usdc_transfer(
    s: &mut State,
    vault: AccountId,
    proposer: AccountId,
    to: AccountId,
    amount: Amount,
    at: u64,
) -> ProposalId {
    let nonce = s.custody[&vault].next_nonce;
    send(
        s,
        proposer,
        Call::Propose {
            account: vault,
            slot: Slot::Main,
            nonce,
            expires_ms: at + ROTATE_DELAY_MS + MIN_PROPOSAL_MS,
            action: Action::Transfer {
                asset: AssetId::USDC,
                to,
                amount,
            },
        },
        at,
    )
    .expect("non-MINE transfer proposal must accept the 48h expiry window");
    s.custody[&vault].proposals[Slot::Main as usize]
        .as_ref()
        .expect("proposal stored")
        .id(vault, Slot::Main)
}

fn approve_treasury_quorum(
    s: &mut State,
    signers: &[AccountId; 7],
    id: ProposalId,
    proposed_at: u64,
) -> u64 {
    let mut at = proposed_at;
    for signer in &signers[1..4] {
        at += 1_000;
        send(s, *signer, Call::Approve(id), at).expect("treasury approval must succeed");
    }
    at
}

fn ready_ms(s: &State, vault: AccountId) -> u64 {
    s.custody[&vault].proposals[Slot::Main as usize]
        .as_ref()
        .expect("proposal stored")
        .ready_ms
        .expect("treasury quorum must make the proposal ready")
}

#[test]
fn d489_treasury_non_mine_transfer_waits_full_48h_timelock() {
    let (mut s, vault, signers) = d489_treasury_state();
    let to = key(2);
    let vault_balance: Amount = 1_000_000;
    let cap: Amount = 20_000;
    seed_usdc(&mut s, vault, vault_balance);

    let proposed_at = s.time_ms + 1_000;
    let id = propose_usdc_transfer(&mut s, vault, signers[0], to, cap, proposed_at);
    let quorum_at = approve_treasury_quorum(&mut s, &signers, id, proposed_at);
    let ready_at = ready_ms(&s, vault);
    assert_eq!(ready_at, quorum_at + ROTATE_DELAY_MS);

    assert_eq!(
        send(&mut s, signers[0], Call::Execute(id), ready_at - 1),
        Err(Refusal::CustodyNotReady)
    );
    send(&mut s, signers[0], Call::Execute(id), ready_at)
        .expect("non-MINE transfer must execute at the 48h boundary");

    assert_eq!(
        s.external_balances.get(&(vault, AssetId::USDC)),
        Some(&(vault_balance - cap))
    );
    assert_eq!(s.external_balances.get(&(to, AssetId::USDC)), Some(&cap));
    check_assets(&s).expect("post-transfer asset invariants hold");
}

#[test]
fn d489_treasury_non_mine_transfer_over_day_cap_is_refused() {
    let (mut s, vault, signers) = d489_treasury_state();
    let to = key(2);
    let vault_balance: Amount = 1_000_000;
    let cap: Amount = 20_000;
    seed_usdc(&mut s, vault, vault_balance);

    let proposed_at = s.time_ms + 1_000;
    let id = propose_usdc_transfer(&mut s, vault, signers[0], to, cap + 1, proposed_at);
    approve_treasury_quorum(&mut s, &signers, id, proposed_at);
    let ready_at = ready_ms(&s, vault);

    assert_eq!(
        send(&mut s, signers[0], Call::Execute(id), ready_at),
        Err(Refusal::OverLimit)
    );
    assert_eq!(
        s.external_balances.get(&(vault, AssetId::USDC)),
        Some(&vault_balance)
    );
    assert_eq!(s.external_balances.get(&(to, AssetId::USDC)), None);
    check_assets(&s).expect("refused transfer preserves asset invariants");
}
