//! The account's ring pushed with the stream (`Session::watch_ring`): every block's message
//! proves the owners and session keys under the block's root, so a session key's terms and
//! nonce are known at the top without a read; a proof that does not hold is a fault, never a
//! ring. And the life a page signs: short for play, long for what an owner signs.
use commonware_cryptography::Signer as _;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_node::{
    exec::keys_key,
    types::{key_of, Tx},
};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
    session::{PLAY_LIFE_BLOCKS, TX_LIFE_BLOCKS},
};

const SESSION_SECRET: &str = "0x4444444444444444444444444444444444444444444444444444444444444444";

fn tx_of(signed: &str) -> Tx {
    let json = Json::parse(signed).unwrap();
    Tx::decode(&parse_hex(json.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap()
}

fn sub(page: &Page) -> Subscription {
    Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    }
}

/// The one block the page took from `message`.
fn taken(page: &mut Page, message: &Json) -> Json {
    let answer = Json::parse(&page.block(&message.canonical())).unwrap();
    assert_eq!(
        answer.get("status").and_then(Json::as_str),
        Some("final"),
        "{answer:?}"
    );
    let blocks = answer.get("blocks").and_then(Json::as_arr).unwrap();
    assert_eq!(blocks.len(), 1);
    blocks[0].clone()
}

/// The next block, with `txs`, as the page's subscription has it, taken.
fn next(world: &mut World, page: &mut Page, txs: Vec<Tx>) -> Json {
    let message = block_message(&world.step(txs, true), &sub(page));
    taken(page, &message)
}

struct Setup {
    world: World,
    page: Page,
    public: String,
}

/// A page whose account has authorised a session key, the authorisation carried.
fn authorised() -> Setup {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(3);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let first = block_message(&world.step(Vec::new(), true), &sub(&page));
    taken(&mut page, &first);
    let public = Page::public_of(SESSION_SECRET).unwrap();
    let height = world.sim.chain.head.height;
    let grant = page
        .authorise(&public, 15, "1000000000000000000000", "0", height + 1000, 0)
        .unwrap();
    let carried = block_message(&world.step(vec![tx_of(&grant)], true), &sub(&page));
    taken(&mut page, &carried);
    let address = key_of(&key.public_key());
    assert!(
        world.sim.chain.prove(&keys_key(&address)).0.is_some(),
        "the chain carried the authorisation"
    );
    Setup {
        world,
        page,
        public,
    }
}

#[test]
fn a_watched_ring_is_proven_with_every_block_and_carries_the_session_keys_nonce() {
    let Setup {
        mut world,
        mut page,
        public,
    } = authorised();
    let address = page.0.address();
    let ring_key = keys_key(&address);
    // Not watched: not asked for, and nothing reported.
    assert!(!page.0.watch().contains(&ring_key));
    let block = next(&mut world, &mut page, Vec::new());
    assert!(block.get("ring").unwrap().is_null());

    page.watch_ring(true);
    assert_eq!(
        page.0.watch()[..2],
        [mine_node::exec::account_key(&address), ring_key.clone()]
    );
    let block = next(&mut world, &mut page, Vec::new());
    let ring = block.get("ring").unwrap();
    assert_eq!(ring.get("exists").and_then(Json::as_bool), Some(true));
    let keys = ring.get("keys").and_then(Json::as_arr).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(
        keys[0].get("key").and_then(Json::as_str),
        Some(public.as_str())
    );
    assert_eq!(keys[0].get("nonce").and_then(Json::as_int), Some(0));
    assert!(block
        .get("faults")
        .and_then(Json::as_arr)
        .unwrap()
        .is_empty());

    // The session key signs a bet at its proven nonce; the next block's ring shows it spent.
    page.use_session_key(SESSION_SECRET).unwrap();
    let bet = page
        .house_bet(100, r#"[{"kind":153,"amount":"1000000000000000000"}]"#, 0)
        .unwrap();
    let block = next(&mut world, &mut page, vec![tx_of(&bet)]);
    let mine = block.get("mine").and_then(Json::as_arr).unwrap();
    assert_eq!(mine.len(), 1, "{block:?}");
    assert_eq!(
        mine[0].get("ok").and_then(Json::as_bool),
        Some(true),
        "{block:?}"
    );
    let keys = block
        .get("ring")
        .and_then(|r| r.get("keys"))
        .and_then(Json::as_arr)
        .unwrap();
    assert_eq!(keys[0].get("nonce").and_then(Json::as_int), Some(1));
}

#[test]
fn a_ring_whose_proof_does_not_hold_is_a_fault_and_not_a_ring() {
    let Setup {
        mut world,
        mut page,
        ..
    } = authorised();
    page.watch_ring(true);
    let ring_key = hex(&keys_key(&page.0.address()));
    let mut message = block_message(&world.step(Vec::new(), true), &sub(&page));
    // The gateway says the ring is gone: its proof is of a leaf that is there.
    let Json::Obj(pairs) = &mut message else {
        panic!("a block message is an object")
    };
    let Some(Json::Arr(entries)) = pairs.get_mut("watched") else {
        panic!("the message proves the watched leaves")
    };
    let entry = entries
        .iter_mut()
        .find(|e| e.get("key").and_then(Json::as_str) == Some(ring_key.as_str()))
        .expect("the ring is among them");
    let Json::Obj(fields) = entry else {
        panic!("an entry is an object")
    };
    fields.insert("leaf".into(), Json::Null);
    let block = taken(&mut page, &message);
    assert!(block.get("ring").unwrap().is_null());
    let faults = block.get("faults").and_then(Json::as_arr).unwrap();
    assert!(
        faults
            .iter()
            .any(|f| f.as_str() == Some("the ring's proof does not hold")),
        "{faults:?}"
    );
}

#[test]
fn play_is_signed_to_land_within_its_short_life_and_an_owners_call_within_the_long_one() {
    let Setup {
        mut world,
        mut page,
        public,
    } = authorised();
    let block = next(&mut world, &mut page, Vec::new());
    let height = block.get("height").and_then(Json::as_int).unwrap() as u64;
    assert_eq!(PLAY_LIFE_BLOCKS, 30);
    assert_eq!(TX_LIFE_BLOCKS, 100);
    // The account's own key signing play, then the session key: both the short life.
    let bet = tx_of(
        &page
            .house_bet(100, r#"[{"kind":153,"amount":"1"}]"#, 1)
            .unwrap(),
    );
    assert_eq!(bet.until, Some(height + PLAY_LIFE_BLOCKS));
    page.use_session_key(SESSION_SECRET).unwrap();
    let bet = tx_of(
        &page
            .house_bet(100, r#"[{"kind":153,"amount":"1"}]"#, 0)
            .unwrap(),
    );
    assert_eq!(bet.until, Some(height + PLAY_LIFE_BLOCKS));
    assert!(bet.live_at(height + PLAY_LIFE_BLOCKS) && !bet.live_at(height + PLAY_LIFE_BLOCKS + 1));
    // What only the account's key may sign keeps the long life, with a session key in use.
    let revoke = tx_of(&page.revoke_key(&public, 1).unwrap());
    assert_eq!(revoke.until, Some(height + TX_LIFE_BLOCKS));
    // A miner's claim keeps the long life too.
    let claim = page.0.claim(1, mine_core::keccak256(b"a piece"));
    assert_eq!(
        Tx::decode(&claim.bytes).unwrap().until,
        Some(height + TX_LIFE_BLOCKS)
    );
}
