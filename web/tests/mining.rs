//! Mining from a browser tab (`session::mining`): the session signs a claim and an answer in the
//! chain's own bytes, and a gateway's one-shot read of a mining leaf is believed only when its
//! proof holds under the root the session verified at that height.
use commonware_cryptography::Signer as _;
use draupnir_mining::piece;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_node::types::{key_of, Call, Tx};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};

fn tx_of(signed: &str) -> Tx {
    let json = Json::parse(signed).unwrap();
    Tx::decode(&parse_hex(json.get("tx").unwrap().as_str().unwrap()).unwrap()).unwrap()
}

fn status(answer: &str) -> String {
    Json::parse(answer)
        .unwrap()
        .get("status")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string()
}

#[test]
fn a_claim_and_an_answer_are_signed_in_the_chains_bytes() {
    let world = World::new(local());
    let key = world.sim.local.player_key(2);
    let address = key_of(&key.public_key());
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let chain = parse_hex(&page.chain_id()).unwrap().try_into().unwrap();

    let claim = tx_of(&page.claim(42, &hex(&[7u8; 32])).unwrap());
    assert_eq!(
        (claim.signer, claim.nonce),
        (address, 0),
        "claims are not counted"
    );
    assert_eq!(
        claim.call,
        Call::Claim {
            minute: 42,
            commitment: [7; 32]
        }
    );
    assert!(claim.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert_eq!(claim.encode().len(), 145, "MINING-CHAIN.md 1");
    assert!(page.claim(42, "00").is_err());

    let input = piece::input(&chain, &[1; 32], &[2; 32], 3, &address);
    let proved = piece::work_with_proof(&input, 2_000, 1 << 20);
    let (y, pi) = (hex(proved.y.as_bytes()), hex(proved.proof.as_bytes()));
    let outputs = format!("{}{}", &y[2..], &y[2..]);
    let proofs = format!("{}{}", &pi[2..], &pi[2..]);
    let answer = tx_of(
        &page
            .answer(5, "0x0309", &format!("0x{outputs}"), &format!("0x{proofs}"))
            .unwrap(),
    );
    let Call::Answer {
        hour,
        account,
        proven,
    } = &answer.call
    else {
        panic!("not an answer")
    };
    assert_eq!((*hour, *account, proven.len()), (5, address, 2));
    assert_eq!((proven[0].minute, proven[1].minute), (3, 9));
    assert_eq!(proven[0].output, proved.y);
    assert_eq!(proven[0].proof, proved.proof);
    assert!(answer.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert!(
        page.answer(5, "0x03", &format!("0x{outputs}"), &format!("0x{proofs}"))
            .is_err(),
        "two results for one minute"
    );

    // A first check (decision 138): one minute, its result and proof, for this account.
    let first = tx_of(&page.first(3, &y, &pi).unwrap());
    assert_eq!((first.signer, first.nonce), (address, 0));
    assert_eq!(
        first.call,
        Call::First {
            account: address,
            minute: 3,
            output: Box::new(proved.y),
            proof: Box::new(proved.proof),
        }
    );
    assert!(first.verify(&chain, &mine_node::wallet::WalletRules::settled()));
    assert_eq!(first.encode().len(), 105 + 32 + 8 + 512);
    assert!(page.first(3, "0x00", &pi).is_err());
}

#[test]
fn a_mining_read_is_believed_only_under_a_verified_root() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(2);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    for _ in 0..3 {
        let message = block_message(&world.step(Vec::new(), true), &sub);
        page.block(&message.canonical());
    }
    let height = world.sim.chain.head.height;
    let reply = |world: &World, key: &str, leaf: Option<String>| {
        let (real, proof) = world.sim.chain.prove(&parse_hex(key).unwrap());
        let leaf = leaf.or(real.map(|l| hex(&l)));
        Json::obj([
            ("t", Json::from("read")),
            ("key", Json::from(key)),
            ("height", Json::Int(world.sim.chain.head.height as i64)),
            ("leaf", leaf.map(Json::from).unwrap_or(Json::Null)),
            ("proof", Json::from(hex(&proof.encode()))),
        ])
        .canonical()
    };

    // The open minute's opening, read and proven; it decodes to its seed and beacon.
    let minute = (0..100_000u64)
        .find(|m| {
            world
                .sim
                .chain
                .prove(&parse_hex(&page.mining_key("opened", *m).unwrap()).unwrap())
                .0
                .is_some()
        })
        .expect("a block opened a minute");
    let opened = page.mining_key("opened", minute).unwrap();
    let answer = page.read_mining("opened", minute, &reply(&world, &opened, None));
    assert_eq!(status(&answer), "proven", "{answer}");
    let leaf = Json::parse(&answer).unwrap();
    let leaf = leaf.get("leaf").unwrap();
    assert!(
        leaf.get("seed").is_some() && leaf.get("beacon").is_some(),
        "{answer}"
    );

    // The account's claims of hour 0: no leaf, and that absence is proven too.
    let claims = page.mining_key("claims", 0).unwrap();
    let answer = page.read_mining("claims", 0, &reply(&world, &claims, None));
    assert_eq!(
        answer,
        format!("{{\"height\":{height},\"leaf\":null,\"status\":\"proven\"}}")
    );

    // The account's shares of hour 0 (what waits for its check): none, proven.
    let share = page.mining_key("share", 0).unwrap();
    assert!(
        share.starts_with("0x6b6d"),
        "the kernel's share key: {share}"
    );
    let answer = page.read_mining("share", 0, &reply(&world, &share, None));
    assert_eq!(
        answer,
        format!("{{\"height\":{height},\"leaf\":null,\"status\":\"proven\"}}")
    );
    // A share leaf decodes to its amounts; one made up is refused.
    let made = mine_node::kcodec::share(&mine_kernel::state::Share {
        minutes: 2,
        landed: 0,
        waiting: 500,
        withheld: 0,
        held: 0,
        first: 0,
        earliest: 0,
    });
    let decoded = mine_web::session::mining::decode("share", Some(&made)).unwrap();
    assert_eq!(
        decoded.canonical(),
        "{\"first\":\"0\",\"held\":\"0\",\"landed\":\"0\",\"minutes\":2,\"waiting\":\"500\",\"withheld\":\"0\"}"
    );
    let lie = reply(&world, &share, Some(hex(&made)));
    assert_eq!(status(&page.read_mining("share", 0, &lie)), "bad");

    // A leaf the gateway made up is refused; so is the right answer to another key.
    let lie = reply(&world, &opened, Some(format!("0x{}", "11".repeat(64))));
    assert_eq!(status(&page.read_mining("opened", minute, &lie)), "bad");
    assert_eq!(
        status(&page.read_mining("opened", minute + 1, &reply(&world, &opened, None))),
        "bad"
    );

    // A read at a height the session has not verified yet is asked again later.
    let pending = block_message(&world.step(Vec::new(), true), &sub);
    let early = reply(&world, &opened, None);
    assert_eq!(status(&page.read_mining("opened", minute, &early)), "later");
    page.block(&pending.canonical());
    assert_eq!(
        status(&page.read_mining("opened", minute, &early)),
        "proven"
    );

    // The same true proof, once the session has verified more than 50 blocks past it, is stale:
    // true of an old state, so not believed (`mine_light::mining::STALE_BLOCKS`).
    for _ in 0..=mine_light::mining::STALE_BLOCKS {
        let message = block_message(&world.step(Vec::new(), true), &sub);
        page.block(&message.canonical());
    }
    let answer = page.read_mining("opened", minute, &early);
    assert_eq!(status(&answer), "stale", "{answer}");
    assert_eq!(
        status(&page.read_mining("opened", minute, &reply(&world, &opened, None))),
        "proven"
    );
}
