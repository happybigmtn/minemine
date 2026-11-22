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
    if call.requires_until() {
        let until = sim
            .chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
        Tx::sign_until(&sim.chain.config.chain_id, key, nonce, until, call)
    } else {
        Tx::sign(&sim.chain.config.chain_id, key, nonce, call)
    }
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
    // What it was sent at the network's start came in this hour, so it has the base.
    let allowance = u64::from(sim.chain.kernel.allowance_of(&account));
    assert_eq!(allowance, u64::from(sim.chain.params().general_allowance));
    // It spends its hour's allowance, a mempool's worth at a time and a turn's length a block.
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
        while !pool.is_empty() {
            let block = turn(&mut sim, &mut pool);
            assert!(!block.is_empty() && block.iter().all(|(_, why)| why == "ok"));
        }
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

fn crowd(players: usize) -> Sim {
    let mut sim = Sim::new(Local {
        validators: 4,
        players,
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
    sim.check_root = false;
    sim
}

#[test]
fn under_a_flood_from_funded_accounts_every_account_has_its_turn_and_an_honest_revocation_lands_at_once(
) {
    use mine_node::mempool::PER_ACCOUNT_PER_BLOCK;
    use std::collections::BTreeMap;
    // More accounts than the lane has turns for: 160 accounts at sixteen a block want 2,560
    // places of 2,000. The first sixty hold ordinary MINE; the rest hold mined MINE, which
    // cannot be sent, so what they sign is refused by its own rule and costs them allowance.
    const ACCOUNTS: usize = 160;
    let mut sim = crowd(ACCOUNTS);
    let mut pool = Mempool::default();
    let lane = sim.chain.params().general_lane as usize;
    assert!(ACCOUNTS * PER_ACCOUNT_PER_BLOCK > lane);
    let honest = sim.local.player_key(ACCOUNTS - 1);
    let session = ed25519::PrivateKey::from_seed(52_000);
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
    assert_eq!(turn(&mut sim, &mut pool)[0].1, "ok");

    // An hour on, what the funded accounts hold counts toward their allowance.
    sim.block(3_600_000, vec![]);
    // Every other account floods: a mempool's worth each, 10,176 transactions.
    let to = public(&sim.local.player_key(0));
    let before: BTreeMap<Key, u32> = (0..ACCOUNTS - 1)
        .map(|i| {
            let key = public(&sim.local.player_key(i));
            (key, sim.chain.kernel.allowance_of(&AccountId(key)))
        })
        .collect();
    for i in 0..ACCOUNTS - 1 {
        let key = sim.local.player_key(i);
        let from = sim.chain.next_nonce(&public(&key), None, &transfer(to, 1));
        for nonce in from..from + MAX_MEMPOOL_PER_SIGNER as u64 {
            let tx = signed(&sim, &key, nonce, transfer(to, 1));
            assert!(pool.admit(tx, &sim.chain, sim.chain.head.height));
        }
    }
    // The honest account's revocation arrives last, behind all of it.
    let revoke = Call::Kernel(TxBody::RevokeKey {
        by: Authority::AccountKey,
        key: AccountId(public(&session)),
    });
    let nonce = sim.chain.next_nonce(&public(&honest), None, &revoke);
    let revocation = signed(&sim, &honest, nonce, revoke);
    assert!(pool.admit(revocation.clone(), &sim.chain, sim.chain.head.height));

    // The very next block carries it: one from each account before a second from any.
    let block = turn(&mut sim, &mut pool);
    assert_eq!(block.len(), lane);
    let place = block.iter().position(|(tx, _)| tx.id() == revocation.id());
    assert!(place.is_some_and(|at| at < ACCOUNTS), "{place:?}");
    assert!(sim.chain.kernel.keys[&AccountId(public(&honest))]
        .get(&AccountId(public(&session)))
        .is_none());
    // And the block is shared evenly: every account that asked has within one turn of every
    // other, and none more than a turn's length.
    let mut carried: BTreeMap<Key, usize> = BTreeMap::new();
    for (tx, _) in &block {
        *carried.entry(tx.signer).or_default() += 1;
    }
    let flooders: Vec<usize> = before
        .keys()
        .map(|k| carried.get(k).copied().unwrap_or(0))
        .collect();
    let (least, most) = (
        flooders.iter().min().unwrap(),
        flooders.iter().max().unwrap(),
    );
    assert!(
        *least >= lane / ACCOUNTS && *most <= PER_ACCOUNT_PER_BLOCK && most - least <= 1,
        "{least}..{most}"
    );

    // The flood runs out: what an account can have carried in the hour is its allowance, which
    // is a base and what its MINE at stake adds. After that its transactions take no place.
    let mut all = carried;
    let mut blocks = 1;
    loop {
        let block = turn(&mut sim, &mut pool);
        if block.is_empty() {
            break;
        }
        for (tx, _) in &block {
            *all.entry(tx.signer).or_default() += 1;
        }
        blocks += 1;
        assert!(blocks < 20, "the flood did not end");
    }
    for (key, allowance) in &before {
        let got = all.get(key).copied().unwrap_or(0);
        assert!(
            got <= *allowance as usize && got <= MAX_MEMPOOL_PER_SIGNER,
            "{got} of {allowance}"
        );
    }
    // No account has less than the base, and one that holds MINE has more. (Mined MINE is
    // ordinary MINE, decision 150, so the accounts that mined count it too.)
    let base = sim.chain.params().general_allowance;
    assert!(before.values().all(|a| *a >= base) && before.values().any(|a| *a > base));
    assert!(
        blocks <= MAX_MEMPOOL_PER_SIGNER / PER_ACCOUNT_PER_BLOCK + 2,
        "{blocks} blocks"
    );
}

#[test]
fn a_counted_transaction_that_expires_in_the_mempool_is_not_put_in_a_block() {
    let mut sim = sim();
    let mut pool = Mempool::default();
    let honest = sim.local.player_key(4);
    let to = public(&sim.local.player_key(1));
    let height = sim.chain.head.height;
    // Live for exactly the next block and no later: taken in now, dead before a proposer that
    // was away or had a full lane could carry it.
    let call = transfer(to, 1);
    let nonce = sim.chain.next_nonce(&public(&honest), None, &call);
    let tx = Tx::sign_until(&sim.chain.config.chain_id, &honest, nonce, height + 1, call);
    assert!(pool.admit(tx.clone(), &sim.chain, height));
    // A block goes by without it: its last height has passed.
    sim.block(200, vec![]);
    assert!(sim.chain.head.height >= tx.until.unwrap());
    assert_eq!(sim.chain.may_sign(&tx), Err("node/expired".into()));
    // The uncounted path asks `may_sign` before a transaction is picked; the counted one must
    // not offer it either, or every proposer carries a dead transaction that execution refuses.
    assert!(pool.pick(&sim.chain).is_empty());
}

#[test]
fn whose_turn_is_first_is_drawn_from_the_seed_and_not_from_the_keys() {
    let mut sim = crowd(40);
    let mut pool = Mempool::default();
    let to = public(&sim.local.player_key(0));
    let mut firsts = std::collections::BTreeSet::new();
    for round in 0..8u64 {
        for i in 1..40 {
            let key = sim.local.player_key(i);
            let nonce = sim.chain.next_nonce(&public(&key), None, &transfer(to, 1));
            assert!(pool.admit(
                signed(&sim, &key, nonce, transfer(to, 1)),
                &sim.chain,
                sim.chain.head.height
            ));
        }
        let block = turn(&mut sim, &mut pool);
        assert_eq!(block.len(), 39, "round {round}");
        firsts.insert(block[0].0.signer);
    }
    // In key order the same account would be first in all eight blocks.
    assert!(
        firsts.len() >= 4,
        "{} different accounts were first",
        firsts.len()
    );
}
