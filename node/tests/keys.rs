//! Session keys through execution (`docs/build/KEYS.md`): what a transaction signed by one is,
//! what the chain does with it, and that a key nobody authorised costs an account nothing.
use commonware_cryptography::{ed25519, Signer as _};
use mine_kernel::{
    keys::{EVERY_SCOPE, MINE as MINING, PLAY},
    AccountId, Asset, Authority, KeyGrant, Lobby, TxBody, MINE,
};
use mine_node::{
    local::Local,
    sim::Sim,
    types::{key_of, Call, Key, Tx, SESSION_MARK},
};
use mine_table::PlayCall;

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

fn key(seed: u64) -> ed25519::PrivateKey {
    ed25519::PrivateKey::from_seed(seed)
}

fn public(key: &ed25519::PrivateKey) -> Key {
    key_of(&key.public_key())
}

fn grant(session: &ed25519::PrivateKey, scope: u8, limit: u128, tips: u128, expires: u64) -> Call {
    Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: AccountId(public(session)),
            scope,
            limit,
            tips,
            expires,
        },
    })
}

fn swap(amount: u128) -> Call {
    // A trade: a position in the forward, which is what the trade scope covers now.
    Call::Kernel(TxBody::FwdOpen {
        side: mine_kernel::Side::Buy,
        mine: amount,
        least: 0,
    })
}

fn tip(to: Key, amount: u128) -> Call {
    Call::Kernel(TxBody::Transfer {
        to: AccountId(to),
        asset: Asset::Mine,
        amount,
        tag: 3,
    })
}

/// A call for `account` signed by `session`, with the session key's nonce as the state has it
/// plus `ahead`.
fn by(
    sim: &Sim,
    account: &ed25519::PrivateKey,
    session: &ed25519::PrivateKey,
    ahead: u64,
    call: Call,
) -> Tx {
    let (a, k) = (public(account), public(session));
    let nonce = if call.counted() {
        sim.chain.next_nonce(&a, Some(&k), &call) + ahead
    } else {
        0
    };
    if call.requires_until() {
        let until = sim
            .chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
        Tx::sign_for_until(&sim.chain.config.chain_id, a, session, nonce, until, call)
    } else {
        Tx::sign_for(&sim.chain.config.chain_id, a, session, nonce, call)
    }
}

fn whys(sim: &mut Sim, txs: Vec<Tx>) -> Vec<String> {
    sim.block(200, txs)
        .receipts
        .into_iter()
        .map(|r| if r.ok { "ok".into() } else { r.why })
        .collect()
}

#[test]
fn a_session_key_signs_for_its_account_inside_its_terms_and_is_refused_outside_them() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let k = key(9_001);
    let account = AccountId(public(&a));
    let height = sim.chain.head.height;
    // The account's own key authorises the session key: 5 MINE a day, 1 MINE of tips.
    let txs = sim.sign(vec![(
        &a,
        grant(&k, EVERY_SCOPE, 5 * MINE, MINE, height + 5_000),
    )]);
    assert_eq!(whys(&mut sim, txs), ["ok"]);
    let nonce = sim.chain.kernel.accounts[&account].nonce;
    // The session key buys in, trades and tips for the account, in one block, with its own
    // nonces; the account's nonce does not move.
    let enter = sim.enter(&a, 0, 0);
    let txs = vec![
        by(&sim, &a, &k, 0, enter),
        by(&sim, &a, &k, 1, swap(2 * MINE)),
        by(&sim, &a, &k, 2, tip(public(&b), MINE)),
    ];
    assert_eq!(whys(&mut sim, txs), ["ok", "ok", "ok"]);
    assert_eq!(sim.chain.kernel.accounts[&account].nonce, nonce);
    let live = *sim.chain.kernel.keys[&account]
        .get(&AccountId(public(&k)))
        .unwrap();
    assert_eq!((live.nonce, live.spent, live.tipped), (3, 3 * MINE, MINE));
    assert!(sim
        .chain
        .kernel
        .holds
        .contains_key(&(Lobby { tier: 0, room: 0 }, account)));
    // Over its limit, over its tips, and out of its scope: each refused with its reason.
    let txs = vec![
        by(&sim, &a, &k, 0, swap(2 * MINE + 1)),
        by(&sim, &a, &k, 1, tip(public(&b), 1)),
        by(
            &sim,
            &a,
            &k,
            2,
            Call::Kernel(TxBody::Transfer {
                to: AccountId(public(&b)),
                asset: Asset::Ember,
                amount: 1,
                tag: 0,
            }),
        ),
        by(
            &sim,
            &a,
            &k,
            3,
            Call::Kernel(TxBody::Stake {
                amount: MINE,
                months: 0,
            }),
        ),
        by(
            &sim,
            &a,
            &k,
            4,
            grant(&k, EVERY_SCOPE, 1_000 * MINE, MINE, height + 5_000),
        ),
    ];
    assert_eq!(
        whys(&mut sim, txs),
        [
            "kernel/OverLimit",
            "kernel/OverTips",
            "kernel/OutOfScope",
            "kernel/OutOfScope",
            "kernel/NotOwner"
        ]
    );
    // The account's key revokes it. In the block of the revocation the key's transaction after
    // it is refused, and so is everything it signs from then on.
    let revoke = sim.sign(vec![(
        &a,
        Call::Kernel(TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: AccountId(public(&k)),
        }),
    )]);
    let after = by(&sim, &a, &k, 0, swap(1));
    assert_eq!(
        whys(&mut sim, revoke.into_iter().chain([after]).collect()),
        ["ok", "kernel/NoSuchKey"]
    );
    let later = by(&sim, &a, &k, 0, swap(1));
    assert_eq!(whys(&mut sim, vec![later]), ["kernel/NoSuchKey"]);
    assert!(sim.chain.kernel.keys[&account].keys.is_empty());
}

#[test]
fn play_and_mining_signed_by_a_session_key_need_its_scope_and_an_operators_call_needs_its_own_key()
{
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let (player, miner, stranger) = (key(9_101), key(9_102), key(9_103));
    let height = sim.chain.head.height;
    let txs = sim.sign(vec![
        (&a, grant(&player, PLAY, MINE, 0, height + 5_000)),
        (&a, grant(&miner, MINING, 0, 0, height + 5_000)),
    ]);
    assert_eq!(whys(&mut sim, txs), ["ok", "ok"]);
    let open = || {
        Call::Play(PlayCall::Open {
            table: 99,
            round: 0,
            link: [0; 32],
        })
    };
    let claim = || Call::Claim {
        minute: u64::MAX,
        commitment: [0; 32],
    };
    let update = || Call::Update {
        host: 1,
        country: *b"NL",
        gateway: String::new(),
    };
    let txs = vec![
        // Play: the key with play in its scope reaches the table layer, which has no such table.
        by(&sim, &a, &player, 0, open()),
        by(&sim, &a, &miner, 0, open()),
        by(&sim, &a, &stranger, 0, open()),
        // A claim: the key with mining in its scope reaches the mining layer.
        by(&sim, &a, &miner, 0, claim()),
        by(&sim, &a, &player, 0, claim()),
        by(&sim, &a, &stranger, 0, claim()),
        // What an operator sends is its own key's.
        by(&sim, &a, &player, 0, update()),
    ];
    let got = whys(&mut sim, txs);
    assert_eq!(got[0], "table/no-such-table");
    assert_eq!(got[1], "kernel/OutOfScope");
    assert_eq!(got[2], "kernel/NoSuchKey");
    assert!(got[3].starts_with("mining/"), "{}", got[3]);
    assert_eq!(got[4], "kernel/OutOfScope");
    assert_eq!(got[5], "kernel/NoSuchKey");
    assert_eq!(got[6], "node/owner-only");
    // Past its last height a key plays and mines no more.
    let short = key(9_104);
    let height = sim.chain.head.height;
    let txs = sim.sign(vec![(&a, grant(&short, PLAY, MINE, 0, height + 3))]);
    assert_eq!(whys(&mut sim, txs), ["ok"]);
    let tx = by(&sim, &a, &short, 0, open());
    assert_eq!(whys(&mut sim, vec![tx]), ["table/no-such-table"]);
    sim.block(200, Vec::new());
    let tx = by(&sim, &a, &short, 0, open());
    assert_eq!(whys(&mut sim, vec![tx]), ["kernel/KeyExpired"]);
}

#[test]
fn a_session_keys_signature_names_the_chain_the_account_and_the_key() {
    let sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let k = key(9_201);
    let chain = sim.chain.config.chain_id;
    let tx = Tx::sign_for(&chain, public(&a), &k, 4, swap(MINE));
    assert!(tx.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert_eq!(Tx::decode(&tx.encode()), Some(tx.clone()));
    // The same bytes are not a transaction of another chain.
    let mut other = chain;
    other[0] ^= 1;
    assert!(!tx.verify(&other, &mine_node::wallet::WalletRules::settled()));
    // The signature does not carry to another account the key might also sign for.
    let mut moved = tx.clone();
    moved.signer = public(&b);
    assert!(!moved.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    // Nor to another session key, nor to no session key at all: it is not the signature of
    // the key's own account, and an account's signature is not a session key's.
    let mut renamed = tx.clone();
    renamed.session = Some(public(&key(9_202)));
    assert!(!renamed.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    let mut own = tx.clone();
    own.signer = public(&k);
    own.session = None;
    assert!(!own.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    let mut lifted = Tx::sign(&chain, &k, 4, swap(MINE));
    assert!(lifted.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    lifted.signer = public(&a);
    lifted.session = Some(public(&k));
    assert!(!lifted.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    // Nor to another nonce or another call.
    let mut again = tx.clone();
    again.nonce = 5;
    assert!(!again.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    let mut more = tx.clone();
    more.call = swap(2 * MINE);
    assert!(!more.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    // An account is never its own session key: such bytes are no transaction.
    let mut same = Tx::sign(&chain, &a, 0, swap(MINE));
    same.session = Some(public(&a));
    assert!(!same.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert_eq!(Tx::decode(&same.encode()), None);
    // The mark is a tag no call has, so the two forms cannot be read as one another.
    let bytes = tx.encode();
    assert_eq!(bytes[40], SESSION_MARK);
    assert_eq!(
        bytes.len(),
        Tx::sign(&chain, &a, 4, swap(MINE)).encode().len() + 33
    );
    let mut twice = bytes[..73].to_vec();
    twice.extend_from_slice(&bytes[40..]);
    assert_eq!(Tx::decode(&twice), None);
}

#[test]
fn a_key_nobody_authorised_takes_nothing_of_the_accounts_in_a_mempool_or_a_block() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let (k, stranger) = (key(9_301), key(9_302));
    let account = AccountId(public(&a));
    // Before the state knows either key, neither may sign anything for the account: a
    // validator's mempool and a gateway ask this before they count a transaction against it.
    let unknown = by(&sim, &a, &k, 0, swap(1));
    assert_eq!(sim.chain.may_sign(&unknown), Err("kernel/NoSuchKey".into()));
    let height = sim.chain.head.height;
    let txs = sim.sign(vec![(&a, grant(&k, PLAY, MINE, 0, height + 5_000))]);
    assert_eq!(whys(&mut sim, txs), ["ok"]);
    assert_eq!(sim.chain.may_sign(&by(&sim, &a, &k, 0, swap(1))), Ok(()));
    let forged = by(&sim, &a, &stranger, 0, swap(1));
    assert!(forged.verify(
        &sim.chain.config.chain_id,
        &mine_node::wallet::WalletRules::settled()
    ));
    assert_eq!(sim.chain.may_sign(&forged), Err("kernel/NoSuchKey".into()));
    // The account's own key always may.
    let own = sim.sign(vec![(&a, swap(MINE))]).remove(0);
    assert_eq!(sim.chain.may_sign(&own), Ok(()));
    // In a block, a stranger's transactions change nothing of the account: not its nonce, not
    // its allowance, not its key's nonce. The account's own transaction beside them goes through.
    let before = sim.chain.kernel.accounts[&account].clone();
    let ring = sim.chain.kernel.keys[&account].clone();
    let mut txs: Vec<Tx> = (0..20)
        .map(|n| by(&sim, &a, &stranger, n, swap(1)))
        .collect();
    txs.push(by(
        &sim,
        &a,
        &stranger,
        0,
        Call::Kernel(TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: AccountId(public(&k)),
        }),
    ));
    let got = whys(&mut sim, txs);
    assert!(got.iter().all(|why| why == "kernel/NoSuchKey"), "{got:?}");
    assert_eq!(sim.chain.kernel.accounts[&account], before);
    assert_eq!(sim.chain.kernel.keys[&account], ring);
    assert_eq!(whys(&mut sim, vec![own]), ["ok"]);
}

/// The Android miner builds a session key's claim and answer in its own Rust, with no part of
/// this crate (`android/miner-core/src/account.rs`, `claim_for` and `answer_for`). Both are
/// held to the same vectors, which this crate's own signing made: `session-tx.txt` beside the
/// miner's other vectors.
#[test]
fn a_session_keys_claim_and_answer_are_the_bytes_the_android_miner_is_held_to() {
    use draupnir_mining::{entropy::vdf::Elem, minute::Proven};
    use mine_node::types::dec;
    let vectors: std::collections::BTreeMap<&str, &str> =
        include_str!("../../../android/miner-core/tests/vectors/session-tx.txt")
            .lines()
            .filter_map(|l| l.split_once(' '))
            .collect();
    let session = dec::<ed25519::PrivateKey>(&[7u8; 32]).unwrap();
    let account = public(&dec::<ed25519::PrivateKey>(&[9u8; 32]).unwrap());
    let chain = [0xab; 32];
    let claim = Tx::sign_for(
        &chain,
        account,
        &session,
        0,
        Call::Claim {
            minute: 1_234_567,
            commitment: [3; 32],
        },
    );
    let elem = |b: u8| {
        let mut bytes = [0u8; 256];
        bytes[255] = b;
        Elem::from_slice(&bytes).unwrap()
    };
    let answer = Tx::sign_for(
        &chain,
        account,
        &session,
        0,
        Call::Answer {
            hour: 20_576,
            account,
            proven: vec![Proven {
                minute: 4,
                output: elem(5),
                proof: elem(6),
            }],
        },
    );
    assert!(
        claim.verify(&chain, &mine_node::wallet::WalletRules::settled())
            && answer.verify(&chain, &mine_node::wallet::WalletRules::settled())
    );
    assert_eq!(Tx::decode(&claim.encode()), Some(claim.clone()));
    if std::env::var("PRINT_VECTORS").is_ok() {
        println!("claim {}", mine_core::hex(&claim.encode()));
        println!("answer {}", mine_core::hex(&answer.encode()));
    }
    assert_eq!(mine_core::hex(&claim.encode()), vectors["claim"]);
    assert_eq!(mine_core::hex(&answer.encode()), vectors["answer"]);
}

/// `Chain::next_nonce` names the nonce a counted call of the signer must carry next. A session
/// key whose grant has landed but is not written into the ring yet is written there — at the
/// ring's floor — by its first counted transaction (`owners::settle`, `keys::grant`): for such
/// a key `next_nonce` must say the floor, not zero, or the transaction it is asked to number
/// is refused `kernel/BadNonce` (`docs/build/reviews/session-key.md`).
#[test]
fn next_nonce_names_the_floor_of_a_grant_that_has_landed_but_is_not_written() {
    use mine_kernel::{
        Authoriser, KeyGrant, KeyRing, Owner, OwnerChange, OwnerSet, Pending, Prompted, SessionKey,
    };
    let mut chain = Local {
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
    }
    .chain();
    let account = public(&key(9));
    let session = public(&key(10));
    let live = public(&key(11));
    let stranger = public(&key(12));
    let height = chain.head.height + 1;
    let grant = |key: Key, expires: u64| KeyGrant {
        key: AccountId(key),
        scope: EVERY_SCOPE,
        limit: 10 * MINE,
        tips: MINE,
        expires,
    };
    let ring = |pending: Option<Pending>, keys: Vec<SessionKey>| KeyRing {
        authoriser: Authoriser::Owners(OwnerSet {
            owners: vec![Owner::Key(account)],
            pending,
        }),
        floor: 7,
        keys,
        prompted: Prompted::default(),
        spare_epoch: 0,
        spare: 0,
    };
    let pending = |key: Key| Pending {
        change: OwnerChange::Grant(grant(key, height + 1_000)),
        lands: height,
        by: Owner::Key(account),
    };
    let session_key = |key: Key, nonce: u64| SessionKey {
        key: AccountId(key),
        scope: EVERY_SCOPE,
        limit: 10 * MINE,
        tips: MINE,
        expires: height + 1_000,
        nonce,
        day: 0,
        spent: 0,
        tipped: 0,
        general_epoch: 0,
        general: 0,
        prompted: false,
    };
    let call = tip(public(&key(20)), MINE);
    assert!(call.counted());
    // A landed grant for a key the ring does not hold: it will be written at the floor.
    chain
        .kernel
        .keys
        .insert(AccountId(account), ring(Some(pending(session)), vec![]));
    assert_eq!(chain.next_nonce(&account, Some(&session), &call), 7);
    // A key no grant waits for and the ring does not hold: nothing to sign at, as before.
    assert_eq!(chain.next_nonce(&account, Some(&stranger), &call), 0);
    // A key the ring holds: its own nonce, whether or not a grant for another waits.
    chain.kernel.keys.insert(
        AccountId(account),
        ring(Some(pending(session)), vec![session_key(live, 9)]),
    );
    assert_eq!(chain.next_nonce(&account, Some(&live), &call), 9);
    assert_eq!(chain.next_nonce(&account, Some(&session), &call), 7);
    // A grant that finds the ring full when it lands is dropped and must not sign: the ring
    // answers for it as for a stranger's.
    let full = (21..=24).map(|n| session_key(public(&key(n)), 0)).collect();
    chain
        .kernel
        .keys
        .insert(AccountId(account), ring(Some(pending(session)), full));
    assert_eq!(chain.next_nonce(&account, Some(&session), &call), 0);
    // And a grant whose height has not come: the same.
    chain.kernel.keys.insert(
        AccountId(account),
        ring(
            Some(Pending {
                lands: height + 100,
                ..pending(session)
            }),
            vec![],
        ),
    );
    assert_eq!(chain.next_nonce(&account, Some(&session), &call), 0);
}
