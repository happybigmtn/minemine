//! Owners through execution (`docs/build/WALLET.md`): a passkey's assertion and a plain key's
//! signature as a transaction carries them, every refusal of the proof, and what the chain does
//! with an owner's transaction. The vectors in `tests/vectors/wallet.json` are made here and
//! checked again by `client/test/wallet-vectors.test.ts`, which is written from the document.
mod common;

use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{hex, Json};
use mine_kernel::{
    keys::{EVERY_SCOPE, MINE as SCOPE_MINE, PLAY, TIP, TRADE},
    AccountId, Asset, Authority, KeyGrant, Owner, OwnerChange, TxBody, MINE,
};
use mine_node::{
    kcodec,
    local::{self, Local},
    sim::Sim,
    types::{key_of, Call, Key, Tx},
    wallet::{
        self,
        soft::{self, Assertion, Passkey},
        Proof, Refused, WalletRules,
    },
};
use mine_table::PlayCall;

/// The wait of a change of owners on this file's networks, in blocks.
const WAIT: u64 = 12;
/// How many blocks ahead an owner being added agrees for, in this file.
const AGREED_FOR: u64 = 40;
const RP: &str = "prrp.fun";
const ORIGIN: &str = "https://prrp.fun";

fn sim() -> Sim {
    // Every network of this process has the settled site and a short wait.
    local::set_wallet(None, Some(WAIT));
    let local = Local {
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
    };
    let mut genesis = local.genesis();
    common::prefund_players(&local, &mut genesis);
    let mut sim = Sim::on(local, genesis.build().expect("the genesis builds"));
    sim.check_root = true;
    sim
}

fn passkey(n: u8) -> Passkey {
    Passkey::new(&[n; 32]).expect("a private key")
}

fn public(key: &ed25519::PrivateKey) -> Key {
    key_of(&key.public_key())
}

fn grant(key: Key, limit: u128, tips: u128, expires: u64) -> Call {
    Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: AccountId(key),
            scope: EVERY_SCOPE,
            limit,
            tips,
            expires,
        },
    })
}

/// The call that adds a plain key as an owner of `account`, with the key's agreement.
fn add_key(sim: &Sim, account: Key, key: &ed25519::PrivateKey) -> Call {
    Call::AddOwner {
        owner: Owner::Key(public(key)),
        expires: sim.chain.head.height + AGREED_FOR,
        accept: wallet::accept_by_key(
            &sim.chain.config.chain_id,
            &account,
            sim.chain.head.height + AGREED_FOR,
            key,
        ),
    }
}

fn transfer(to: Key, amount: u128) -> Call {
    Call::Kernel(TxBody::Transfer {
        to: AccountId(to),
        asset: Asset::Mine,
        amount,
        tag: 0,
    })
}

/// A call for the account `passkey` names, or for `account`, signed by the passkey with the
/// account's nonce as the state has it.
fn prompt(sim: &Sim, account: Key, passkey: &Passkey, call: Call) -> Tx {
    let nonce = sim.chain.next_nonce(&account, None, &call);
    let until = sim
        .chain
        .head
        .height
        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
    let challenge =
        Tx::owner_challenge_until(&sim.chain.config.chain_id, &account, nonce, until, &call);
    let assertion = passkey.assert(RP, ORIGIN, &challenge);
    Tx::with_assertion_until(account, passkey.public(), nonce, until, call, assertion)
}

fn as_owner(sim: &Sim, account: Key, key: &ed25519::PrivateKey, call: Call) -> Tx {
    let nonce = sim.chain.next_nonce(&account, None, &call);
    let until = sim
        .chain
        .head
        .height
        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
    Tx::sign_owner_until(&sim.chain.config.chain_id, account, key, nonce, until, call)
}

fn whys(sim: &mut Sim, txs: Vec<Tx>) -> Vec<String> {
    sim.block(200, txs)
        .receipts
        .into_iter()
        .map(|r| if r.ok { "ok".into() } else { r.why })
        .collect()
}

fn check(sim: &Sim, tx: &Tx) -> Result<(), &'static str> {
    tx.check(&sim.chain.config.chain_id, &sim.chain.config.wallet)
}

/// A network with the account a passkey names holding 50 MINE.
fn with_account(n: u8) -> (Sim, Passkey, Key) {
    let mut sim = sim();
    let passkey = passkey(n);
    let account = wallet::passkey_account(&passkey.public());
    let payer = sim.local.player_key(0);
    let txs = sim.sign(vec![(&payer, transfer(account, 50 * MINE))]);
    assert_eq!(whys(&mut sim, txs), ["ok"]);
    (sim, passkey, account)
}

fn skip(sim: &mut Sim, blocks: u64) {
    for _ in 0..blocks {
        sim.block(200, vec![]);
    }
}

#[test]
fn a_passkey_owns_the_account_its_key_names_and_authorises_a_session_key() {
    let (mut sim, passkey, account) = with_account(7);
    let session = ed25519::PrivateKey::from_seed(9_100);
    let height = sim.chain.head.height;
    let (limit, tips) = sim.chain.kernel.prompt_ceilings();
    let call = grant(public(&session), limit, tips, height + 1_000);
    let tx = prompt(&sim, account, &passkey, call.clone());
    assert_eq!(check(&sim, &tx), Ok(()));
    assert_eq!(sim.chain.may_sign(&tx), Ok(()));
    assert_eq!(Tx::decode(&tx.encode()), Some(tx.clone()));
    assert_eq!(whys(&mut sim, vec![tx.clone()]), ["ok"]);
    let ring = &sim.chain.kernel.keys[&AccountId(account)];
    assert!(ring.get(&AccountId(public(&session))).is_some());
    assert_eq!(sim.chain.kernel.accounts[&AccountId(account)].nonce, 1);
    // The session key now signs for the account.
    let pay = Tx::sign_for_until(
        &sim.chain.config.chain_id,
        account,
        &session,
        0,
        sim.chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS),
        transfer(public(&sim.local.player_key(1)), tips / 2),
    );
    assert_eq!(whys(&mut sim, vec![pay]), ["ok"]);

    // The same transaction again: the account's nonce has passed.
    assert_eq!(whys(&mut sim, vec![tx.clone()]), ["kernel/BadNonce"]);
    // The same assertion under the next nonce, or under another call, another account or
    // another chain: its challenge is the hash of none of those.
    let Some(Proof::Passkey { .. }) = &tx.owner else {
        panic!("a passkey's proof");
    };
    let mut next = tx.clone();
    next.nonce = 1;
    assert_eq!(check(&sim, &next), Err("wallet/BadChallenge"));
    let mut other = tx.clone();
    other.call = grant(public(&session), limit, tips, height + 1_001);
    assert_eq!(check(&sim, &other), Err("wallet/BadChallenge"));
    let mut moved = tx.clone();
    moved.signer = public(&sim.local.player_key(2));
    assert_eq!(check(&sim, &moved), Err("wallet/BadChallenge"));
    assert_eq!(
        tx.check(&[9; 32], &sim.chain.config.wallet),
        Err("wallet/BadChallenge")
    );
    // A block that carries one is not a block.
    assert!(sim.try_block(200, 1, vec![next]).is_err());
}

#[test]
fn what_a_passkey_may_not_sign_the_kernel_refuses() {
    let (mut sim, passkey, account) = with_account(8);
    let to = public(&sim.local.player_key(1));
    let height = sim.chain.head.height;
    let lowest = sim.chain.kernel.buy_in(0).unwrap();
    let most = lowest * u128::from(sim.chain.params().prompt_limit_buy_ins);
    let over = grant([5; 32], most + 1, 0, height + 1_000);
    let long = grant(
        [5; 32],
        MINE,
        0,
        // Two blocks pass before this one is asked for: one block over the ceiling then.
        height + 4 + sim.chain.params().prompt_life_blocks,
    );
    let own = Owner::Passkey(passkey.public());
    let asks = [
        (transfer(to, MINE), "kernel/NeedsKey"),
        (over, "kernel/OverCeiling"),
        (long, "kernel/OverCeiling"),
        (
            Call::Kernel(TxBody::RemoveOwner { owner: own }),
            "kernel/LastOwner",
        ),
        (
            Call::Kernel(TxBody::CancelOwnerChange),
            "kernel/NothingPending",
        ),
    ];
    for (call, why) in asks {
        let tx = prompt(&sim, account, &passkey, call);
        assert_eq!(whys(&mut sim, vec![tx]), [why]);
    }
    assert_eq!(
        sim.chain.kernel.accounts[&AccountId(account)].mine,
        50 * MINE
    );
    // An owner's proof carries a kernel transaction or a buy-in, and nothing else.
    let play = Call::Play(PlayCall::Open {
        table: 1,
        round: 0,
        link: [0; 32],
    });
    let tx = prompt(&sim, account, &passkey, play);
    assert_eq!(check(&sim, &tx), Ok(()));
    assert_eq!(sim.chain.may_sign(&tx), Err("node/owner-form".into()));
    assert_eq!(whys(&mut sim, vec![tx]), ["node/owner-form"]);
}

#[test]
fn an_owner_that_is_not_the_accounts_costs_it_nothing() {
    let (mut sim, passkey, account) = with_account(9);
    let before = sim.chain.kernel.accounts[&AccountId(account)].clone();
    // Another passkey, and a plain key, each with a proof that verifies.
    let stranger = self::passkey(10);
    let key = ed25519::PrivateKey::from_seed(9_200);
    let call = add_key(&sim, account, &key);
    let txs = vec![
        prompt(&sim, account, &stranger, call.clone()),
        as_owner(&sim, account, &key, call.clone()),
    ];
    for tx in &txs {
        assert_eq!(check(&sim, tx), Ok(()));
        assert_eq!(sim.chain.may_sign(tx), Err("kernel/NotOwner".into()));
    }
    assert_eq!(whys(&mut sim, txs), ["kernel/NotOwner", "kernel/NotOwner"]);
    assert_eq!(sim.chain.kernel.accounts[&AccountId(account)], before);
    // An account that does not exist has no owner.
    let nowhere = wallet::passkey_account(&stranger.public());
    let tx = prompt(&sim, nowhere, &stranger, add_key(&sim, nowhere, &key));
    assert_eq!(sim.chain.may_sign(&tx), Err("kernel/NotOwner".into()));
    assert_eq!(whys(&mut sim, vec![tx]), ["kernel/NoAccount"]);
    let _ = passkey;
}

#[test]
fn a_secret_phrases_key_is_added_after_the_wait_and_then_owns() {
    let (mut sim, passkey, account) = with_account(11);
    let phrase = ed25519::PrivateKey::from_seed(9_300);
    // An owner is added only with its own agreement, for this account on this chain: not
    // bare, not with nobody's signature, not with an agreement to own another account, and not
    // with another key's.
    let owner = Owner::Key(public(&phrase));
    let bare = prompt(
        &sim,
        account,
        &passkey,
        Call::Kernel(TxBody::AddOwner { owner }),
    );
    assert_eq!(whys(&mut sim, vec![bare]), ["node/bare-add-owner"]);
    let elsewhere = public(&sim.local.player_key(3));
    let other = ed25519::PrivateKey::from_seed(9_399);
    let chain = sim.chain.config.chain_id;
    let until = sim.chain.head.height + AGREED_FOR;
    for (expires, accept) in [
        (
            until,
            wallet::Accept::Key {
                signature: vec![0; 64],
            },
        ),
        (
            until,
            wallet::accept_by_key(&chain, &elsewhere, until, &phrase),
        ),
        (
            until,
            wallet::accept_by_key(&[3; 32], &account, until, &phrase),
        ),
        (
            until,
            wallet::accept_by_key(&chain, &account, until, &other),
        ),
        // An agreement for one height, stretched to a later one.
        (
            until + 1_000,
            wallet::accept_by_key(&chain, &account, until, &phrase),
        ),
    ] {
        let call = Call::AddOwner {
            owner,
            expires,
            accept,
        };
        let forged = prompt(&sim, account, &passkey, call);
        assert_eq!(check(&sim, &forged), Err("wallet/NotAccepted"));
        assert!(sim.try_block(200, 1, vec![forged]).is_err());
    }
    // So nobody writes a key into an account of their own without that key's holder.
    let squatter = sim.local.player_key(3);
    let squat = Call::AddOwner {
        owner,
        expires: until,
        accept: wallet::accept_by_key(&chain, &account, until, &phrase),
    };
    let tx = Tx::sign(&chain, &squatter, 0, squat);
    assert_eq!(check(&sim, &tx), Err("wallet/NotAccepted"));
    // A passkey agrees by an assertion over the account's challenge.
    let device = self::passkey(13);
    let challenge = wallet::accept_challenge(&chain, &account, until);
    let agreed = device.assert(RP, ORIGIN, &challenge);
    let add_device = |assertion: Assertion| Call::AddOwner {
        owner: Owner::Passkey(device.public()),
        expires: until,
        accept: wallet::Accept::Passkey {
            auth_data: assertion.auth_data,
            client_data: assertion.client_data,
            signature: assertion.signature,
        },
    };
    let tx = prompt(&sim, account, &passkey, add_device(agreed));
    assert_eq!(check(&sim, &tx), Ok(()));
    assert_eq!(Tx::decode(&tx.encode()), Some(tx));
    let wrong = device.assert(RP, ORIGIN, &[1; 32]);
    let tx = prompt(&sim, account, &passkey, add_device(wrong));
    assert_eq!(check(&sim, &tx), Err("wallet/NotAccepted"));

    let add = add_key(&sim, account, &phrase);
    let tx = prompt(&sim, account, &passkey, add);
    assert_eq!(whys(&mut sim, vec![tx]), ["ok"]);
    let lands = sim.chain.head.height + WAIT;
    let set = sim.chain.kernel.owner_set(&AccountId(account)).unwrap();
    assert_eq!(set.owners, vec![Owner::Passkey(passkey.public())]);
    let waiting = set.pending.unwrap();
    assert_eq!(
        (waiting.change, waiting.lands),
        (OwnerChange::Add(Owner::Key(public(&phrase))), lands)
    );
    // Until then the phrase's key is nobody here.
    let to = public(&sim.local.player_key(1));
    let early = as_owner(&sim, account, &phrase, transfer(to, MINE));
    assert_eq!(sim.chain.may_sign(&early), Err("kernel/NotOwner".into()));
    assert_eq!(whys(&mut sim, vec![early]), ["kernel/NotOwner"]);
    skip(&mut sim, WAIT - 2);
    assert_eq!(sim.chain.head.height + 1, lands);
    // From the block at `lands` it owns: a plain key sends MINE, which no passkey may.
    let pay = as_owner(&sim, account, &phrase, transfer(to, MINE));
    assert_eq!(sim.chain.may_sign(&pay), Ok(()));
    assert_eq!(whys(&mut sim, vec![pay.clone()]), ["ok"]);
    assert_eq!(
        sim.chain.kernel.accounts[&AccountId(account)].mine,
        49 * MINE
    );
    // An owner's signature is under its own namespace: the same bytes are no ordinary
    // transaction of the phrase's key, and no ordinary signature is an owner's.
    let mut plain = pay.clone();
    plain.owner = None;
    assert_eq!(check(&sim, &plain), Err("node/bad-signature"));
    let ordinary = Tx::sign(&sim.chain.config.chain_id, &phrase, 2, transfer(to, MINE));
    let mut lifted = ordinary.clone();
    lifted.signer = account;
    lifted.owner = Some(Proof::Key {
        pk: public(&phrase),
    });
    assert_eq!(check(&sim, &lifted), Err("wallet/BadSignature"));
    // The ring's leaf holds the owners and reads back; the root built from nothing agrees
    // (`Sim::check_root`), and so does a state restored from its bytes.
    let ring = &sim.chain.kernel.keys[&AccountId(account)];
    assert_eq!(kcodec::read_keys(&kcodec::keys(ring)).as_ref(), Some(ring));
    let restored = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(restored.root(), sim.chain.root());
    // A session key asks for no change of owners.
    let session = ed25519::PrivateKey::from_seed(9_301);
    let height = sim.chain.head.height;
    let tx = as_owner(
        &sim,
        account,
        &phrase,
        grant(public(&session), MINE, 0, height + 500),
    );
    assert_eq!(whys(&mut sim, vec![tx]), ["ok"]);
    let grab = Tx::sign_for_until(
        &sim.chain.config.chain_id,
        account,
        &session,
        0,
        sim.chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS),
        add_key(&sim, account, &session),
    );
    assert_eq!(whys(&mut sim, vec![grab]), ["kernel/NotOwner"]);
}

/// One assertion as a case: what was signed, under which rules, and the verdict.
struct Case {
    name: &'static str,
    rules: WalletRules,
    pk: [u8; 33],
    challenge: [u8; 32],
    assertion: Assertion,
    expect: Result<(), Refused>,
}

/// Every refusal of an assertion, each from the least change to one that is taken, and the
/// forms of `clientDataJSON` that are and are not taken.
fn cases() -> Vec<Case> {
    let passkey = passkey(21);
    let pk = passkey.public();
    let challenge = [0xfb; 32];
    let good = passkey.assert(RP, ORIGIN, &challenge);
    let rules = WalletRules::settled();
    let mut out = Vec::new();
    let mut case = |name, rules: &WalletRules, pk, assertion: Assertion, expect| {
        out.push(Case {
            name,
            rules: rules.clone(),
            pk,
            challenge,
            assertion,
            expect,
        });
    };
    // Signs again after changing what is signed, so that only the change is wrong.
    let resigned = |auth_data: Vec<u8>, client_data: Vec<u8>| Assertion {
        signature: passkey.sign(&auth_data, &client_data),
        auth_data,
        client_data,
    };
    let with_client = |text: &str| resigned(good.auth_data.clone(), text.as_bytes().to_vec());
    let b64 = String::from_utf8(wallet::base64url(&challenge).to_vec()).unwrap();
    let head =
        format!("{{\"type\":\"webauthn.get\",\"challenge\":\"{b64}\",\"origin\":\"{ORIGIN}\"");

    case("taken", &rules, pk, good.clone(), Ok(()));
    // The proof's sizes and its key.
    let short = resigned(good.auth_data[..36].to_vec(), good.client_data.clone());
    case(
        "authData of 36 bytes",
        &rules,
        pk,
        short,
        Err(Refused::BadProof),
    );
    let mut long = soft::auth_data(RP, 0x05);
    long.resize(257, 0);
    let long = resigned(long, good.client_data.clone());
    case(
        "authData of 257 bytes",
        &rules,
        pk,
        long,
        Err(Refused::BadProof),
    );
    let mut most = soft::auth_data(RP, 0x05);
    most.resize(256, 0);
    let most = resigned(most, good.client_data.clone());
    case("authData of 256 bytes", &rules, pk, most, Ok(()));
    let padded = format!(
        "{head},\"crossOrigin\":false,\"pad\":\"{}\"}}",
        "x".repeat(700)
    );
    let big = with_client(&format!("{padded}{}", " ".repeat(1_025 - padded.len())));
    case(
        "clientData of 1,025 bytes",
        &rules,
        pk,
        big,
        Err(Refused::BadProof),
    );
    let mut off = pk;
    off[1..].copy_from_slice(&[0xff; 32]);
    case(
        "a key off the curve",
        &rules,
        off,
        good.clone(),
        Err(Refused::BadProof),
    );
    let mut uncompressed = pk;
    uncompressed[0] = 4;
    case(
        "a key with another prefix",
        &rules,
        uncompressed,
        good.clone(),
        Err(Refused::BadProof),
    );
    // The rpId and the flags.
    let elsewhere = resigned(
        soft::auth_data("evil.example", 0x05),
        good.client_data.clone(),
    );
    case("another rpId", &rules, pk, elsewhere, Err(Refused::WrongRp));
    let absent = resigned(soft::auth_data(RP, 0x04), good.client_data.clone());
    case(
        "the user not present",
        &rules,
        pk,
        absent,
        Err(Refused::NoPresence),
    );
    let unverified = resigned(soft::auth_data(RP, 0x01), good.client_data.clone());
    case(
        "the user not verified",
        &rules,
        pk,
        unverified.clone(),
        Err(Refused::NoVerification),
    );
    let lax = WalletRules {
        uv_required: false,
        ..rules.clone()
    };
    case(
        "the user not verified, where the rules do not ask",
        &lax,
        pk,
        unverified,
        Ok(()),
    );
    // Synced, backed up, and a counter that fell: none of it is read.
    let mut synced = soft::auth_data(RP, 0x1d);
    synced[36] = 9;
    let synced = resigned(synced, good.client_data.clone());
    case(
        "the flags BE and BS and a counter",
        &rules,
        pk,
        synced,
        Ok(()),
    );
    // The challenge and the origin.
    let other = passkey.assert(RP, ORIGIN, &[0xfc; 32]);
    case(
        "another challenge",
        &rules,
        pk,
        other,
        Err(Refused::BadChallenge),
    );
    let evil = passkey.assert(RP, "https://evil.example", &challenge);
    case("another origin", &rules, pk, evil, Err(Refused::BadOrigin));
    let slash = passkey.assert(RP, "https://prrp.fun/", &challenge);
    case(
        "the origin with a slash",
        &rules,
        pk,
        slash,
        Err(Refused::BadOrigin),
    );
    let sub = passkey.assert(RP, "https://prrp.fun.evil.example", &challenge);
    case(
        "an origin that begins as ours",
        &rules,
        pk,
        sub,
        Err(Refused::BadOrigin),
    );
    let upper = passkey.assert(RP, "https://PRRP.fun", &challenge);
    case(
        "the origin in another case",
        &rules,
        pk,
        upper,
        Err(Refused::BadOrigin),
    );
    let two =
        WalletRules::parse("prrp.fun=https://prrp.fun,localhost=http://localhost:5173").unwrap();
    let crossed = passkey.assert(RP, "http://localhost:5173", &challenge);
    case(
        "an origin listed for another rpId",
        &two,
        pk,
        crossed,
        Err(Refused::BadOrigin),
    );
    let local = passkey.assert("localhost", "http://localhost:5173", &challenge);
    case("a second rpId with its own origin", &two, pk, local, Ok(()));
    let framed = with_client(&format!("{head},\"crossOrigin\":true}}"));
    case(
        "crossOrigin true",
        &rules,
        pk,
        framed,
        Err(Refused::BadOrigin),
    );
    let top = with_client(&format!(
        "{head},\"crossOrigin\":false,\"topOrigin\":\"https://evil.example\"}}"
    ));
    case("a topOrigin", &rules, pk, top, Err(Refused::BadOrigin));
    // The forms of clientDataJSON.
    let chromium = with_client(&format!(
        "{head},\"crossOrigin\":false,\"other_keys_can_be_added_here\":\"do not compare clientDataJSON against a template. See https://goo.gl/yabPex\"}}"
    ));
    case("Chromium's extra member", &rules, pk, chromium, Ok(()));
    let bare = with_client(&format!("{head}}}"));
    case("no crossOrigin, ending at once", &rules, pk, bare, Ok(()));
    let hidden = with_client(&format!("{head},\"crossOrigin\":true,\"x\":1}}"));
    case(
        "crossOrigin true with more after it",
        &rules,
        pk,
        hidden,
        Err(Refused::BadOrigin),
    );
    let later = with_client(&format!("{head},\"x\":1,\"crossOrigin\":false}}"));
    case(
        "a member before crossOrigin",
        &rules,
        pk,
        later,
        Err(Refused::BadClientData),
    );
    let quoted = with_client(&format!("{head},\"crossOrigin\":\"false\"}}"));
    case(
        "crossOrigin as text",
        &rules,
        pk,
        quoted,
        Err(Refused::BadClientData),
    );
    let create = with_client(&good_text(&good).replace("webauthn.get", "webauthn.create"));
    case(
        "a registration's type",
        &rules,
        pk,
        create,
        Err(Refused::BadClientData),
    );
    let escaped = with_client(&good_text(&good).replace("webauthn.get", "\\u0077ebauthn.get"));
    case(
        "the type with a letter escaped",
        &rules,
        pk,
        escaped,
        Err(Refused::BadClientData),
    );
    let reordered = with_client(&format!(
        "{{\"challenge\":\"{b64}\",\"type\":\"webauthn.get\",\"origin\":\"{ORIGIN}\",\"crossOrigin\":false}}"
    ));
    case(
        "the members in another order",
        &rules,
        pk,
        reordered,
        Err(Refused::BadClientData),
    );
    let spaced = with_client(&good_text(&good).replace("\":\"", "\": \""));
    case(
        "whitespace",
        &rules,
        pk,
        spaced,
        Err(Refused::BadClientData),
    );
    let bom = with_client(&format!("\u{feff}{}", good_text(&good)));
    case(
        "a byte-order mark",
        &rules,
        pk,
        bom,
        Err(Refused::BadClientData),
    );
    let trailing = with_client(&format!("{} ", good_text(&good)));
    case(
        "text after the end",
        &rules,
        pk,
        trailing,
        Err(Refused::BadClientData),
    );
    let open = with_client(&format!("{head},\"crossOrigin\":false,\"x\":1"));
    case(
        "no closing brace",
        &rules,
        pk,
        open,
        Err(Refused::BadClientData),
    );
    let padded = with_client(&good_text(&good).replace(&b64, &format!("{b64}=")));
    case(
        "the challenge padded",
        &rules,
        pk,
        padded,
        Err(Refused::BadClientData),
    );
    let std64 = b64.replace('-', "+").replace('_', "/");
    assert_ne!(
        std64, b64,
        "the vector's challenge has a character of the other alphabet"
    );
    let other_alphabet = with_client(&good_text(&good).replace(&b64, &std64));
    case(
        "the challenge in the other alphabet",
        &rules,
        pk,
        other_alphabet,
        Err(Refused::BadChallenge),
    );
    let twice = with_client(&format!(
        "{head},\"crossOrigin\":false,\"type\":\"webauthn.create\"}}"
    ));
    // A member named again after the fixed head decides nothing: the head is what was signed for.
    case("a second type after the head", &rules, pk, twice, Ok(()));
    // The signature.
    let high = Assertion {
        signature: flip_s(&good.signature),
        ..good.clone()
    };
    case("a high s", &rules, pk, high, Err(Refused::HighS));
    let mut zero_r = good.clone();
    zero_r.signature[..32].fill(0);
    case(
        "r of nothing",
        &rules,
        pk,
        zero_r,
        Err(Refused::BadSignature),
    );
    let mut s_is_n = good.clone();
    s_is_n.signature[32..].copy_from_slice(&ORDER);
    case(
        "s the order",
        &rules,
        pk,
        s_is_n,
        Err(Refused::BadSignature),
    );
    let mut wrong = good.clone();
    wrong.signature[5] ^= 1;
    case(
        "another signature",
        &rules,
        pk,
        wrong,
        Err(Refused::BadSignature),
    );
    let theirs = self::passkey(22).assert(RP, ORIGIN, &challenge);
    case(
        "another passkey's signature",
        &rules,
        pk,
        theirs,
        Err(Refused::BadSignature),
    );
    let mut touched = good.clone();
    touched.auth_data[36] ^= 1;
    case(
        "authData changed after signing",
        &rules,
        pk,
        touched,
        Err(Refused::BadSignature),
    );
    out
}

fn good_text(good: &Assertion) -> String {
    String::from_utf8(good.client_data.clone()).unwrap()
}

/// The order of P-256's group.
const ORDER: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

/// The same signature with `s` in the other half: `n − s`.
fn flip_s(signature: &[u8]) -> Vec<u8> {
    let mut out = signature.to_vec();
    let mut borrow = 0i16;
    for i in (0..32).rev() {
        let d = i16::from(ORDER[i]) - i16::from(signature[32 + i]) - borrow;
        borrow = i16::from(d < 0);
        out[32 + i] = (d + 256 * borrow) as u8;
    }
    out
}

#[test]
fn every_refusal_of_an_assertion_and_every_form_of_client_data() {
    let mut seen = std::collections::BTreeSet::new();
    for case in cases() {
        let got = wallet::check_assertion(
            &case.rules,
            &case.pk,
            &case.challenge,
            &case.assertion.auth_data,
            &case.assertion.client_data,
            &case.assertion.signature,
        );
        assert_eq!(got, case.expect, "{}", case.name);
        if let Err(why) = got {
            seen.insert(why.code());
        }
    }
    for (refused, _) in Refused::ALL {
        assert!(seen.contains(refused.code()), "{refused:?} has no case");
    }
    // A high s is the same signature in its other encoding: normalised, it is taken.
    let good = passkey(21).assert(RP, ORIGIN, &[0xfb; 32]);
    assert_eq!(flip_s(&flip_s(&good.signature)), good.signature);
}

#[test]
fn a_proof_out_of_range_is_not_a_transaction() {
    let (sim, passkey, account) = with_account(12);
    let call = Call::Kernel(TxBody::CancelOwnerChange);
    let tx = prompt(&sim, account, &passkey, call);
    let with = |auth: usize, client: usize| {
        let mut tx = tx.clone();
        if let Some(Proof::Passkey {
            auth_data,
            client_data,
            ..
        }) = &mut tx.owner
        {
            auth_data.resize(auth, 0);
            client_data.resize(client, b' ');
        }
        Tx::decode(&tx.encode()).is_some()
    };
    assert!(with(37, 1) && with(256, 1_024));
    assert!(!with(36, 100) && !with(257, 100) && !with(100, 0) && !with(100, 1_025));
    // A proof of a kind there is not, and a proof beside a session key.
    let mut bytes = tx.encode();
    assert_eq!(bytes[40], wallet::OWNER_MARK);
    bytes[41] = 3;
    assert!(Tx::decode(&bytes).is_none());
    let mut both = tx.clone();
    both.session = Some([4; 32]);
    assert!(Tx::decode(&both.encode()).is_none());
    assert_eq!(check(&sim, &both), Err("node/bad-signature"));
}

fn json_case(case: &Case) -> Json {
    Json::obj([
        ("name", Json::from(case.name)),
        (
            "rpIds",
            Json::Arr(
                case.rules
                    .rp_ids
                    .iter()
                    .map(|r| Json::from(r.as_str()))
                    .collect(),
            ),
        ),
        (
            "origins",
            Json::Arr(
                case.rules
                    .origins
                    .iter()
                    .map(|(rp, o)| {
                        Json::Arr(vec![Json::from(u32::from(*rp)), Json::from(o.as_str())])
                    })
                    .collect(),
            ),
        ),
        ("uvRequired", Json::Bool(case.rules.uv_required)),
        ("pk", Json::from(hex(&case.pk))),
        ("challenge", Json::from(hex(&case.challenge))),
        ("authData", Json::from(hex(&case.assertion.auth_data))),
        ("clientData", Json::from(hex(&case.assertion.client_data))),
        ("signature", Json::from(hex(&case.assertion.signature))),
        (
            "expect",
            Json::from(case.expect.map_or_else(Refused::code, |()| "ok")),
        ),
    ])
}

/// The vectors of `docs/build/WALLET.md`, section 10, that the node makes: the account a
/// passkey names, an owner's bytes and challenge for a fixed call, a plain key's signature over
/// them, a passkey's transaction, and every case of an assertion.
fn vectors() -> String {
    let chain_id = [0x11; 32];
    let passkey = passkey(21);
    let pk = passkey.public();
    let account = wallet::passkey_account(&pk);
    let key = ed25519::PrivateKey::from_seed(77);
    let call = Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: AccountId([0x22; 32]),
            // Frozen WALLET.md §10 test-vector call: pin the 0x0f base scope so adding
            // vertical scopes (e.g. ART) to EVERY_SCOPE does not churn wallet.json.
            scope: PLAY | SCOPE_MINE | TRADE | TIP,
            limit: 100 * MINE,
            tips: 2 * MINE,
            expires: 5_000,
        },
    });
    let call_bytes = {
        // A transaction's bytes after the signer and the nonce, less the signature, are the call.
        let tx = Tx::sign(&chain_id, &key, 0, call.clone()).encode();
        tx[40..tx.len() - 64].to_vec()
    };
    let owner_bytes = Tx::owner_bytes(&chain_id, &account, 3, &call);
    let challenge = Tx::owner_challenge(&chain_id, &account, 3, &call);
    let by_key = Tx::sign_owner(&chain_id, account, &key, 3, call.clone());
    let assertion = passkey.assert(RP, ORIGIN, &challenge);
    let by_passkey = Tx::with_assertion(account, pk, 3, call.clone(), assertion);
    assert_eq!(by_passkey.check(&chain_id, &WalletRules::settled()), Ok(()));
    assert_eq!(by_key.check(&chain_id, &WalletRules::settled()), Ok(()));
    let accept = wallet::accept_by_key(&chain_id, &account, 9_000, &key);
    let wallet::Accept::Key { signature: agreed } = &accept else {
        panic!("a plain key's agreement");
    };
    let agreed = agreed.clone();
    let add = Call::AddOwner {
        owner: Owner::Key(public(&key)),
        expires: 9_000,
        accept,
    };
    Json::obj([
        ("chainId", Json::from(hex(&chain_id))),
        ("passkey", Json::from(hex(&pk))),
        ("passkeyAccount", Json::from(hex(&account))),
        ("nonce", Json::from(3u32)),
        ("call", Json::from(hex(&call_bytes))),
        ("ownerBytes", Json::from(hex(&owner_bytes))),
        (
            "framed",
            Json::from(hex(
                &[&[14u8][..], wallet::OWNER_NAMESPACE, &owner_bytes].concat()
            )),
        ),
        ("challenge", Json::from(hex(&challenge))),
        ("key", Json::from(hex(&public(&key)))),
        ("keyTx", Json::from(hex(&by_key.encode()))),
        ("keySignature", Json::from(hex(&by_key.signature))),
        ("passkeyTx", Json::from(hex(&by_passkey.encode()))),
        (
            "addOwnerChallenge",
            Json::from(hex(&Tx::owner_challenge(&chain_id, &account, 4, &add))),
        ),
        (
            "acceptBytes",
            Json::from(hex(&wallet::accept_bytes(&chain_id, &account, 9_000))),
        ),
        ("acceptExpires", Json::from(9_000u32)),
        ("acceptSignature", Json::from(hex(&agreed))),
        (
            "acceptChallenge",
            Json::from(hex(&wallet::accept_challenge(&chain_id, &account, 9_000))),
        ),
        ("addOwnerCall", Json::from(hex(&add.encode()))),
        ("cases", Json::Arr(cases().iter().map(json_case).collect())),
    ])
    .canonical()
}

#[test]
fn the_vectors_on_file_are_what_this_node_makes() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/wallet.json");
    let made = vectors();
    if std::env::var("WRITE_VECTORS").is_ok() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{made}\n")).unwrap();
    }
    let kept = std::fs::read_to_string(&path).expect("tests/vectors/wallet.json");
    assert_eq!(
        kept.trim_end(),
        made,
        "run with WRITE_VECTORS=1 to write them again"
    );
}

/// What headless Chromium really wrote, in the end-to-end run (`client/e2e/passkey.mjs`): every
/// `clientDataJSON` is taken by the fixed-shape check for its own challenge and origin, and is
/// refused for any other origin or challenge.
#[test]
fn what_chromium_wrote_has_the_fixed_shape() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/chromium-clientdata.json");
    let kept = Json::parse(&std::fs::read_to_string(path).expect("the samples")).unwrap();
    let origin = kept.get("origin").and_then(Json::as_str).unwrap();
    let samples = kept.get("samples").and_then(Json::as_arr).unwrap();
    assert!(samples.len() >= 6);
    let bytes = |sample: &Json, name: &str| {
        let text = sample.get(name).and_then(Json::as_str).unwrap();
        mine_core::parse_hex(&format!("0x{}", text.trim_start_matches("0x"))).unwrap()
    };
    let unbase64 = |text: &str| -> [u8; 32] {
        let value = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            _ => 63,
        };
        let mut bits = 0u32;
        let mut have = 0;
        let mut out = Vec::new();
        for c in text.bytes() {
            bits = bits << 6 | u32::from(value(c));
            have += 6;
            if have >= 8 {
                have -= 8;
                out.push((bits >> have) as u8);
            }
        }
        out.try_into().expect("32 bytes")
    };
    for sample in samples {
        let client = bytes(sample, "clientData");
        let text = String::from_utf8(client.clone()).unwrap();
        let at = text.find("\"challenge\":\"").unwrap() + 13;
        let challenge = unbase64(&text[at..at + 43]);
        assert_eq!(
            wallet::check_client_data(&client, &challenge, [origin].into_iter()),
            Ok(()),
            "{text}"
        );
        assert_eq!(
            wallet::check_client_data(&client, &challenge, ["https://prrp.fun"].into_iter()),
            Err(Refused::BadOrigin)
        );
        assert_eq!(
            wallet::check_client_data(&client, &[7; 32], [origin].into_iter()),
            Err(Refused::BadChallenge)
        );
        // The authenticator said the user was present and verified.
        let auth = bytes(sample, "authData");
        assert_eq!(auth[32] & 5, 5);
    }
}

/// How long checking a passkey's proof takes on this machine, and what a block may carry. Run
/// with `--release -- --ignored --nocapture`; the figure is in `docs/build/WALLET.md`.
#[test]
#[ignore = "a measurement"]
fn what_checking_a_passkeys_proof_costs() {
    let passkey = passkey(21);
    let pk = passkey.public();
    let rules = WalletRules::settled();
    let assertions: Vec<([u8; 32], Assertion)> = (0..200u8)
        .map(|n| ([n; 32], passkey.assert(RP, ORIGIN, &[n; 32])))
        .collect();
    let began = std::time::Instant::now();
    let rounds = 10;
    for _ in 0..rounds {
        for (challenge, a) in &assertions {
            wallet::check_assertion(
                &rules,
                &pk,
                challenge,
                &a.auth_data,
                &a.client_data,
                &a.signature,
            )
            .unwrap();
        }
    }
    let each = began.elapsed() / (rounds * assertions.len() as u32);
    let key = ed25519::PrivateKey::from_seed(5);
    let txs: Vec<Tx> = (0..200u64)
        .map(|n| Tx::sign(&[1; 32], &key, n, Call::Kernel(TxBody::CancelWaiting)))
        .collect();
    let began = std::time::Instant::now();
    for _ in 0..rounds {
        for tx in &txs {
            assert!(tx.verify(&[1; 32], &rules));
        }
    }
    let ed = began.elapsed() / (rounds * txs.len() as u32);
    println!("a passkey's proof: {each:?}; an ed25519 transaction: {ed:?}");
}
