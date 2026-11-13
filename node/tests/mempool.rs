//! The mempool's rules against transactions that cost their sender nothing
//! (`mine_node::mempool`): what is taken in, what is put in a block, and what a final block
//! removes.
use commonware_cryptography::{ed25519, Signer as _};
use mine_kernel::{keys::EVERY_SCOPE, AccountId, Asset, Authority, KeyGrant, Owner, TxBody, MINE};
use mine_node::{
    local::Local,
    mempool::{Mempool, MAX_MEMPOOL_PER_SIGNER},
    sim::Sim,
    types::{key_of, Call, Key, Tx},
    wallet,
};

fn sim() -> Sim {
    let mut sim = Sim::new(Local {
        validators: 4,
        players: 8,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    });
    sim.check_root = true;
    sim
}

fn public(key: &ed25519::PrivateKey) -> Key {
    key_of(&key.public_key())
}

fn transfer(to: Key, amount: u128) -> Call {
    Call::Kernel(TxBody::Transfer {
        to: AccountId(to),
        asset: Asset::Mine,
        amount,
        tag: 0,
    })
}

fn signed(sim: &Sim, key: &ed25519::PrivateKey, nonce: u64, call: Call) -> Tx {
    Tx::sign(&sim.chain.config.chain_id, key, nonce, call)
}

/// A block of what the mempool picks, made final: the block's receipts by transaction.
fn turn(sim: &mut Sim, pool: &mut Mempool) -> Vec<(Tx, String)> {
    let txs = pool.pick(&sim.chain);
    let outcome = sim.block(200, txs.clone());
    let block = sim.last.clone().unwrap();
    pool.carried(&block, &sim.chain);
    pool.prune(&sim.chain, sim.chain.head.height);
    txs.into_iter()
        .zip(outcome.receipts)
        .map(|(tx, r)| (tx, if r.ok { "ok".into() } else { r.why }))
        .collect()
}

#[test]
fn keys_with_no_account_cannot_fill_the_lane_and_an_honest_revocation_lands_in_the_next_block() {
    let mut sim = sim();
    let mut pool = Mempool::default();
    let honest = sim.local.player_key(0);
    let session = ed25519::PrivateKey::from_seed(51_000);
    let height = sim.chain.head.height;
    let grant = Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: AccountId(public(&session)),
            scope: EVERY_SCOPE,
            limit: MINE,
            tips: 0,
            expires: height + 5_000,
        },
    });
    assert!(pool.admit(signed(&sim, &honest, 0, grant), &sim.chain, height));
    assert_eq!(turn(&mut sim, &mut pool).len(), 1);

    // Thirty-two fresh keys, none with an account, sign sixty-four general transactions each.
    // Every signature verifies. None is taken: the kernel would refuse each for nothing.
    let to = public(&sim.local.player_key(1));
    let lane = sim.chain.params().general_lane as usize;
    assert!(
        32 * MAX_MEMPOOL_PER_SIGNER > lane,
        "the flood is larger than the lane"
    );
    let mut flood = Vec::new();
    for k in 0..32u64 {
        let key = ed25519::PrivateKey::from_seed(60_000 + k);
        for nonce in 0..MAX_MEMPOOL_PER_SIGNER as u64 {
            let tx = signed(&sim, &key, nonce, transfer(to, 1));
            assert!(tx.verify(&sim.chain.config.chain_id, &sim.chain.config.wallet));
            assert_eq!(sim.chain.carriable(&tx), Err("kernel/NoAccount"));
            flood.push(tx.clone());
            assert!(!pool.admit(tx, &sim.chain, sim.chain.head.height));
        }
    }
    assert!(pool.is_empty());
    // So are the other forms that cost nothing: a bare kernel addOwner, an owner's proof and a
    // session key's signature for an account that does not exist.
    let ghost = ed25519::PrivateKey::from_seed(60_999);
    let nowhere = [0x77; 32];
    let free = [
        signed(
            &sim,
            &honest,
            1,
            Call::Kernel(TxBody::AddOwner {
                owner: Owner::Key(public(&ghost)),
            }),
        ),
        Tx::sign_owner(
            &sim.chain.config.chain_id,
            nowhere,
            &ghost,
            0,
            transfer(to, 1),
        ),
        Tx::sign_for(
            &sim.chain.config.chain_id,
            nowhere,
            &ghost,
            0,
            transfer(to, 1),
        ),
    ];
    for tx in free {
        assert!(!pool.admit(tx, &sim.chain, sim.chain.head.height));
    }
    assert!(pool.is_empty());

    // A proposer that carries the flood anyway gains nothing that lasts: every one is refused,
    // and an honest validator's mempool holds none of them afterwards.
    let outcome = sim.block(200, flood[..lane].to_vec());
    assert!(outcome.receipts.iter().all(|r| r.why == "kernel/NoAccount"));
    pool.carried(&sim.last.clone().unwrap(), &sim.chain);
    assert!(pool.is_empty());

    // The honest revocation is admitted and is in the very next block.
    let revoke = Call::Kernel(TxBody::RevokeKey {
        by: Authority::AccountKey,
        key: AccountId(public(&session)),
    });
    let nonce = sim.chain.next_nonce(&public(&honest), None, &revoke);
    assert!(pool.admit(
        signed(&sim, &honest, nonce, revoke),
        &sim.chain,
        sim.chain.head.height
    ));
    let carried = turn(&mut sim, &mut pool);
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].1, "ok");
    assert!(sim.chain.kernel.keys[&AccountId(public(&honest))]
        .get(&AccountId(public(&session)))
        .is_none());
    assert!(pool.is_empty());
}

#[test]
fn an_account_whose_allowance_is_spent_takes_no_more_room_until_the_next_hour() {
    let mut sim = sim();
    let mut pool = Mempool::default();
    let spender = sim.local.player_key(2);
    let account = AccountId(public(&spender));
    let to = public(&sim.local.player_key(1));
    let allowance = u64::from(sim.chain.params().general_allowance);
    // It spends its hour's allowance, a mempool's worth at a time.
    let mut sent = 0;
    while sent < allowance {
        let upto = (sent + MAX_MEMPOOL_PER_SIGNER as u64).min(allowance);
        for nonce in sent..upto {
            assert!(pool.admit(
                signed(&sim, &spender, nonce, transfer(to, 1)),
                &sim.chain,
                sim.chain.head.height
            ));
        }
        assert!(turn(&mut sim, &mut pool).iter().all(|(_, why)| why == "ok"));
        sent = upto;
    }
    assert_eq!(sim.chain.kernel.accounts[&account].nonce, allowance);
    // More is not taken, and what a proposer carries of it anyway is refused for nothing and
    // leaves an honest mempool.
    let more: Vec<Tx> = (allowance..allowance + 8)
        .map(|nonce| signed(&sim, &spender, nonce, transfer(to, 1)))
        .collect();
    assert_eq!(sim.chain.carriable(&more[0]), Err("kernel/AllowanceSpent"));
    for tx in &more {
        assert!(!pool.admit(tx.clone(), &sim.chain, sim.chain.head.height));
    }
    assert!(pool.pick(&sim.chain).is_empty());
    let outcome = sim.block(200, more.clone());
    assert_eq!(outcome.receipts[0].why, "kernel/AllowanceSpent");
    assert_eq!(sim.chain.kernel.accounts[&account].nonce, allowance);
}

#[test]
fn a_proposer_that_misorders_an_accounts_transactions_removes_neither_from_another_mempool() {
    let mut sim = sim();
    let mut pool = Mempool::default();
    let honest = sim.local.player_key(3);
    let account = AccountId(public(&honest));
    let to = public(&sim.local.player_key(1));
    let first = signed(&sim, &honest, 0, transfer(to, MINE));
    let second = signed(&sim, &honest, 1, transfer(to, 2 * MINE));
    let height = sim.chain.head.height;
    assert!(pool.admit(first.clone(), &sim.chain, height));
    assert!(pool.admit(second.clone(), &sim.chain, height));
    assert_eq!(pool.len(), 2);

    // A proposer carries only the second: the kernel refuses it, for a nonce that is ahead of
    // the account's, which is no fault of the sender's. Both stay in this validator's mempool.
    let outcome = sim.block(200, vec![second.clone()]);
    assert_eq!(outcome.receipts[0].why, "kernel/BadNonce");
    pool.carried(&sim.last.clone().unwrap(), &sim.chain);
    pool.prune(&sim.chain, sim.chain.head.height);
    assert_eq!(pool.len(), 2);

    // The next proposer carries them the wrong way round: the second is refused again and the
    // first is carried out. The second still stays.
    let outcome = sim.block(200, vec![second.clone(), first.clone()]);
    let whys: Vec<&str> = outcome.receipts.iter().map(|r| r.why.as_str()).collect();
    assert_eq!(whys, ["kernel/BadNonce", ""]);
    pool.carried(&sim.last.clone().unwrap(), &sim.chain);
    pool.prune(&sim.chain, sim.chain.head.height);
    assert_eq!(pool.len(), 1);

    // An honest proposer then carries it, and both transfers have happened.
    let carried = turn(&mut sim, &mut pool);
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].1, "ok");
    assert_eq!(sim.chain.kernel.accounts[&account].nonce, 2);
    assert!(pool.is_empty());
    let _ = wallet::OWNER_MARK;
}
