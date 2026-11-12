//! A session whose key is held outside it (the Android app's native store) signs exactly what a
//! session holding the key signs, and nothing when the holder refuses.
use commonware_cryptography::Signer as _;
use mine_core::{parse_hex, Json};
use mine_node::types::{key_of, Tx};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};
use std::{cell::RefCell, rc::Rc};

fn tx_of(signed: &str) -> Tx {
    let json = Json::parse(signed).unwrap();
    Tx::decode(&parse_hex(json.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap()
}

#[test]
fn a_session_with_an_outside_signer_signs_what_the_key_signs() {
    let world = World::new(local());
    let key = world.sim.local.player_key(3);
    let address = mine_core::hex(&key_of(&key.public_key()));
    let asked: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
    let (outside, log) = (key.clone(), asked.clone());
    let mut external = Page::external(
        &world.anchor(),
        &address,
        Box::new(move |namespace: &[u8], message: &[u8]| {
            log.borrow_mut().push(namespace.to_vec());
            let mut out = [0u8; 64];
            out.copy_from_slice(outside.sign(namespace, message).as_ref());
            Some(out)
        }),
    )
    .unwrap();
    let mut inside = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    assert_eq!(external.address(), inside.address());
    for page in [&mut external, &mut inside] {
        page.describe(&world.description().canonical()).unwrap();
    }
    let (a, b) = (tx_of(&external.enter(0, 4)), tx_of(&inside.enter(0, 4)));
    assert_eq!(
        a, b,
        "the buy-in, its commitment to the secret and its signature"
    );
    let chain = parse_hex(&inside.chain_id()).unwrap().try_into().unwrap();
    assert!(a.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    let names: Vec<_> = asked.borrow().clone();
    assert!(names.contains(&b"DRAUPNIR_TX".to_vec()));
    assert!(names.contains(&b"DRAUPNIR_SEAT_SECRET".to_vec()));
}

#[test]
fn a_refusing_signer_signs_nothing_a_gateway_takes() {
    let world = World::new(local());
    let key = world.sim.local.player_key(4);
    let address = mine_core::hex(&key_of(&key.public_key()));
    let mut page = Page::external(
        &world.anchor(),
        &address,
        Box::new(|_: &[u8], _: &[u8]| None),
    )
    .unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let tx = tx_of(&page.enter(0, 0));
    let chain = parse_hex(&page.chain_id()).unwrap().try_into().unwrap();
    assert!(!tx.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert!(Page::external(&world.anchor(), "0x12", Box::new(|_: &[u8], _: &[u8]| None)).is_err());
}
