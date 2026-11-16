//! The casino from a page (`page::casino`; `docs/build/HOUSE-API.md`, "The page"): a book and a
//! claim signed in the chain's own bytes and landed, the house and an account's EDGE read and
//! believed only under a verified root, EDGE settled to the last close from proven leaves by the
//! chain's own rule, and the catalogue, quote and settlement the chain runs.
use commonware_cryptography::Signer as _;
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

fn field(answer: &str, path: &[&str]) -> Json {
    let mut j = Json::parse(answer).unwrap();
    for p in path {
        j = j.get(p).cloned().unwrap_or(Json::Null);
    }
    j
}

fn reply(world: &World, key: &str) -> String {
    let (leaf, proof) = world.sim.chain.prove(&parse_hex(key).unwrap());
    Json::obj([
        ("t", Json::from("read")),
        ("key", Json::from(key)),
        ("height", Json::Int(world.sim.chain.head.height as i64)),
        (
            "leaf",
            leaf.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null),
        ),
        ("proof", Json::from(hex(&proof.encode()))),
    ])
    .canonical()
}

#[test]
fn page_signatures_expire_soon_after_the_verified_top() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(3);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let message = block_message(&world.step(Vec::new(), true), &sub);
    page.block(&message.canonical());
    let height = world.sim.chain.head.height;
    let signed = page
        .house_bet(100, r#"[{"kind":153,"amount":"1000000000000000000"}]"#, 0)
        .unwrap();
    let tx = tx_of(&signed);
    let until = tx.until.expect("the signed transaction has a last height");
    assert!(until > height && until <= height + 100);
    assert!(tx.live_at(until));
    assert!(!tx.live_at(until + 1));
    assert!(tx.verify(
        &world.sim.chain.config.chain_id,
        &world.sim.chain.config.wallet
    ));
}

#[test]
fn a_page_bets_reads_the_house_and_settles_its_edge_from_proven_leaves() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(3);
    let address = key_of(&key.public_key());
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let step = |world: &mut World, page: &mut Page, txs: Vec<Tx>| {
        let message = block_message(&world.step(txs, true), &sub);
        page.block(&message.canonical());
    };
    step(&mut world, &mut page, Vec::new());

    // The catalogue and a quote are the chain's own: Red at 10 MINE earns 10/19 EDGE.
    let games = Json::parse(&Page::casino_games()).unwrap();
    // Roulette, Dragon Tiger, Ridge's Craps, Evermore's Crash, Span's Blackjack, Zenith's
    // Baccarat, Reach's Limbo, Pour's Sic Bo, Vane's Dice and Equinox's coin flip.
    assert_eq!(games.as_arr().unwrap().len(), 10);
    // An Equinox round replayed in the page by the chain's rules: DAY 1 and NIGHT 2 at 1 MINE on
    // a first flip of DAY: DAY 1 has reached its rung and may ride (×3.84 next) at 1/25 a unit;
    // NIGHT 2 is lost. 0.02 + 0.04 EDGE credited so far.
    let eq = Json::parse(&Page::casino_equinox(
        r#"[{"kind":1,"amount":"1000000000000000000"},{"kind":12,"amount":"1000000000000000000"}]"#,
        "0x00",
    ))
    .unwrap();
    assert_eq!(eq.get("waiting"), Some(&Json::Bool(true)));
    let lamps = eq.get("lamps").unwrap().as_arr().unwrap();
    assert_eq!(lamps[0].get("fate").and_then(Json::as_str), Some("reached"));
    assert_eq!(
        lamps[0].get("next").and_then(Json::as_str),
        Some("3840000000000000000")
    );
    assert_eq!(
        lamps[0].get("rideEdge").and_then(Json::as_str),
        Some("1/25")
    );
    assert_eq!(lamps[1].get("fate").and_then(Json::as_str), Some("lost"));
    assert_eq!(
        eq.get("cost").and_then(Json::as_str),
        Some("60000000000000000")
    );
    // After a ride on NIGHT that lost and the round's end, the ride's C is in it too.
    let over = Json::parse(&Page::casino_equinox(
        r#"[{"kind":1,"amount":"1000000000000000000"},{"kind":12,"amount":"1000000000000000000"}]"#,
        "0x001200ff",
    ))
    .unwrap();
    assert_eq!(over.get("done"), Some(&Json::Bool(true)));
    assert_eq!(over.get("returned").and_then(Json::as_str), Some("0"));
    assert_eq!(
        over.get("cost").and_then(Json::as_str),
        Some("100000000000000000")
    );
    // The page's replay with the strike (the chain digest's finding 4): DAY STRUCK 5 and DAY 1 at
    // 1 MINE each, struck x5, ridden on DAY and won, then taken. The struck bet is worth 5 x 1.71
    // after the first flip and rides at 5 x 7/200 a unit; the round's C is the acceptance's and both
    // rides', the struck one's at x5; it returns 5 x 3.35 and 3.84.
    let pair = r#"[{"kind":101,"amount":"5000000000000000000"},{"kind":1,"amount":"1000000000000000000"}]"#;
    let first = Json::parse(&Page::casino_equinox_struck(pair, "0x00", "[5]")).unwrap();
    assert_eq!(first.get("strike"), Some(&Json::Int(5)));
    let lamps = first.get("lamps").unwrap().as_arr().unwrap();
    assert_eq!(lamps[0].get("struck"), Some(&Json::Bool(true)));
    assert_eq!(
        lamps[0].get("worth").and_then(Json::as_str),
        Some(
            (5u128 * 5 * 10u128.pow(18) * 171 / 100)
                .to_string()
                .as_str()
        )
    );
    assert_eq!(
        lamps[0].get("rideEdge").and_then(Json::as_str),
        Some("7/40")
    );
    // Without the strike the same round reads unstruck, which is what the page reported before.
    let plain = Json::parse(&Page::casino_equinox(pair, "0x00")).unwrap();
    assert_eq!(
        plain.get("lamps").unwrap().as_arr().unwrap()[0]
            .get("worth")
            .and_then(Json::as_str),
        Some((5u128 * 10u128.pow(18) * 171 / 100).to_string().as_str())
    );
    assert_eq!(
        Page::casino_equinox_struck(pair, "0x00", "[]"),
        Page::casino_equinox(pair, "0x00")
    );
    let taken = Json::parse(&Page::casino_equinox_struck(pair, "0x00110010ff", "[5]")).unwrap();
    let mine = 10u128.pow(18);
    let want_c = 5 * mine * 253 / 10_000 + mine / 50 + 5 * mine * 7 / 40 + mine / 25;
    assert_eq!(taken.get("done"), Some(&Json::Bool(true)));
    assert_eq!(
        taken.get("cost").and_then(Json::as_str),
        Some(want_c.to_string().as_str())
    );
    assert_eq!(
        taken.get("returned").and_then(Json::as_str),
        Some(
            (5 * 5 * mine * 335 / 100 + mine * 384 / 100)
                .to_string()
                .as_str()
        )
    );
    // A strike that is not a list of multiples, or more of them than the game has tables, is an
    // error, not a round.
    for bad in ["5", "[-1]", "[2,3]", "x"] {
        assert!(Json::parse(&Page::casino_equinox_struck(pair, "0x00", bad))
            .unwrap()
            .get("error")
            .is_some());
    }
    assert!(Json::parse(&Page::casino_equinox("[]", "0x00"))
        .unwrap()
        .get("error")
        .is_some());
    // A Ridge round replayed in the page by the chain's rules: Pass Line and YES 6 on a come-out
    // 3 + 3 (byte 14): the Pass Line travels to 6, YES 6 wins 7:6.
    let ridge = Json::parse(&Page::casino_craps(
        r#"[{"kind":0,"amount":"10000000000000000000"},{"kind":7,"amount":"6000000000000000000"}]"#,
        "0x0e",
    ))
    .unwrap();
    assert_eq!(ridge.get("puck").and_then(Json::as_int), Some(6));
    let lamps = ridge.get("lamps").unwrap().as_arr().unwrap();
    assert_eq!(lamps[0].get("point").and_then(Json::as_int), Some(6));
    assert_eq!(lamps[0].get("mayOdds"), Some(&Json::Bool(true)));
    assert_eq!(
        lamps[1].get("back").and_then(Json::as_str),
        Some("13000000000000000000")
    );
    assert!(Json::parse(&Page::casino_craps("[]", "0x0e"))
        .unwrap()
        .get("error")
        .is_some());
    let red = Json::parse(&Page::casino_catalogue(100)).unwrap();
    let row = &red.get("bets").unwrap().as_arr().unwrap()[153];
    assert_eq!(row.get("label").and_then(Json::as_str), Some("Red"));
    assert_eq!(row.get("edge").and_then(Json::as_str), Some("1/19"));
    let bets = r#"[{"kind":153,"amount":"10000000000000000000"}]"#;
    let quote = Page::casino_quote(100, bets);
    assert_eq!(
        field(&quote, &["cost"]).as_str(),
        Some((10 * mine_kernel::MINE / 19).to_string().as_str())
    );
    assert!(field(
        &Page::casino_quote(100, r#"[{"kind":999,"amount":"1"}]"#),
        &["error"]
    )
    .as_str()
    .is_some());

    // The book, signed by the page and landed.
    let nonce = world.sim.chain.kernel.accounts[&mine_kernel::AccountId(address)].nonce;
    let tx = tx_of(&page.house_bet(100, bets, nonce).unwrap());
    assert!(matches!(tx.call, Call::HouseBet(_)));
    step(&mut world, &mut page, vec![tx]);
    for _ in 0..3 {
        step(&mut world, &mut page, Vec::new());
    }
    assert_eq!(world.sim.chain.houses.rounds().count(), 0, "settled");

    // The house, proven: its cash moved by the book, its EDGE issued.
    let bank_key = page.casino_key("bank", 0, "").unwrap();
    let bank = page.read_casino("bank", 0, "", &reply(&world, &bank_key));
    assert_eq!(field(&bank, &["status"]).as_str(), Some("proven"), "{bank}");
    assert_eq!(
        field(&bank, &["leaf", "issuedEdge"]).as_str(),
        Some((10 * mine_kernel::MINE / 19).to_string().as_str())
    );
    // The house's ledger for its owners, proven: Roulette's book, the day's, and the closes.
    let ledger_key = page.casino_key("ledger", 100, "").unwrap();
    let ledger = page.read_casino("ledger", 100, "", &reply(&world, &ledger_key));
    assert_eq!(
        field(&ledger, &["status"]).as_str(),
        Some("proven"),
        "{ledger}"
    );
    assert_eq!(
        field(&ledger, &["leaf", "all", "rounds"]).as_str(),
        Some("1")
    );
    assert_eq!(
        field(&ledger, &["leaf", "today", "edge"]).as_str(),
        Some((10 * mine_kernel::MINE / 19).to_string().as_str())
    );
    let today_key = page.casino_key("today", 0, "").unwrap();
    let today = page.read_casino("today", 0, "", &reply(&world, &today_key));
    assert_eq!(field(&today, &["leaf", "accounts"]).as_int(), Some(1));
    assert_eq!(
        field(&today, &["leaf", "bands"]).as_arr().map(|b| b.len()),
        Some(11)
    );
    let closes_key = page.casino_key("closes", 0, "").unwrap();
    let closes = page.read_casino("closes", 0, "", &reply(&world, &closes_key));
    assert_eq!(
        field(&closes, &["status"]).as_str(),
        Some("proven"),
        "{closes}"
    );
    assert_eq!(
        field(&closes, &["leaf", "rows"]).as_arr().map(|r| r.len()),
        Some(0)
    );
    let none_key = page.casino_key("ledger", 105, "").unwrap();
    let none = page.read_casino("ledger", 105, "", &reply(&world, &none_key));
    assert_eq!(
        field(&none, &["leaf"]),
        Json::Null,
        "no book at Zenith: proven absent"
    );

    // The account's last round, proven, and its settlement is the engine's on its outcome.
    let recent_key = page.casino_key("recent", 0, "").unwrap();
    let recent = page.read_casino("recent", 0, "", &reply(&world, &recent_key));
    let record = field(&recent, &["leaf"]).as_arr().unwrap()[0].clone();
    let outcome = record.get("outcome").and_then(Json::as_str).unwrap();
    let settled = Page::casino_settle(100, bets, outcome);
    assert_eq!(
        field(&settled, &["returns"]),
        record.get("returns").cloned().unwrap()
    );

    // A made-up house leaf is refused.
    let lie = {
        let mut j = Json::parse(&reply(&world, &bank_key)).unwrap();
        if let Json::Obj(m) = &mut j {
            m.insert("leaf".into(), Json::from("0x00"));
        }
        j.canonical()
    };
    assert_eq!(
        field(&page.read_casino("bank", 0, "", &lie), &["status"]).as_str(),
        Some("bad")
    );

    // EDGE, settled from proven leaves: pending today; the closes it needs are named.
    let edge_key = page.casino_key("edge", 0, "").unwrap();
    let edge_reply = reply(&world, &edge_key);
    let leaf = field(&edge_reply, &["leaf"]).as_str().unwrap().to_string();
    let days = Json::parse(&Page::edge_close_days(&leaf).unwrap()).unwrap();
    let closes = Json::Arr(
        days.as_arr()
            .unwrap()
            .iter()
            .map(|d| {
                let day = d.as_int().unwrap() as u64;
                let k = page.casino_key("close", day, "").unwrap();
                Json::obj([
                    ("day", Json::Int(day as i64)),
                    ("reply", Json::parse(&reply(&world, &k)).unwrap()),
                ])
            })
            .collect(),
    )
    .canonical();
    let now = page.edge_now("", &reply(&world, &bank_key), &edge_reply, &closes);
    assert_eq!(field(&now, &["status"]).as_str(), Some("proven"), "{now}");

    // A gateway that leaves out a needed close, adds one nobody asked for, or sends one twice
    // is refused: the page never shows a claimable figure as proven from a partial set
    // (CASINO-GRILL finding 3).
    let close_reply = |world: &World, page: &mut Page, day: u64| {
        let k = page.casino_key("close", day, "").unwrap();
        Json::obj([
            ("day", Json::Int(day as i64)),
            ("reply", Json::parse(&reply(world, &k)).unwrap()),
        ])
    };
    let needed: Vec<u64> = days
        .as_arr()
        .unwrap()
        .iter()
        .map(|d| d.as_int().unwrap() as u64)
        .collect();
    assert!(!needed.is_empty());
    let short = Json::Arr(
        needed[1..]
            .iter()
            .map(|d| close_reply(&world, &mut page, *d))
            .collect(),
    )
    .canonical();
    let extra = Json::Arr(
        needed
            .iter()
            .chain([&999])
            .map(|d| close_reply(&world, &mut page, *d))
            .collect(),
    )
    .canonical();
    let twice = Json::Arr(
        needed
            .iter()
            .chain([&needed[0]])
            .map(|d| close_reply(&world, &mut page, *d))
            .collect(),
    )
    .canonical();
    for (why, list) in [("missing", short), ("unasked", extra), ("twice", twice)] {
        let r = page.edge_now("", &reply(&world, &bank_key), &edge_reply, &list);
        assert_eq!(field(&r, &["status"]).as_str(), Some("bad"), "{why}: {r}");
    }
    assert_eq!(
        field(&now, &["edge", "pendingTotal"]).as_str(),
        Some((10 * mine_kernel::MINE / 19).to_string().as_str())
    );
    let chain_view =
        mine_kernel::house::edge_of(&world.sim.chain.kernel, &mine_kernel::AccountId(address));
    assert_eq!(
        field(&now, &["edge"]).canonical(),
        mine_house::view::edge(&chain_view).canonical()
    );

    // The largest stake from proven leaves is the chain's own figure, at the proven height's
    // verified block time and the checked rules' genesis (CASINO-GRILL findings 4 and 6).
    let exposure_key = page.casino_key("exposure", 100, "").unwrap();
    let k = &world.sim.chain.kernel;
    let limits = page.casino_limits(
        100,
        &reply(&world, &bank_key),
        &reply(&world, &exposure_key),
    );
    assert_eq!(
        field(&limits, &["status"]).as_str(),
        Some("proven"),
        "{limits}"
    );
    assert_eq!(
        field(&limits, &["timeMs"]).as_str(),
        Some(k.time_ms.to_string().as_str())
    );
    assert_eq!(
        field(&limits, &["largest"]).as_arr().unwrap()[153],
        Json::from(
            mine_house::view::largest_stake(k, mine_house::games::ROULETTE, 153)
                .unwrap()
                .to_string()
        )
    );
    // How full A2 to A4 are, as the kernel counts them.
    let cap = mine_kernel::house::capacity(k);
    assert_eq!(
        field(&limits, &["load", "capacity"]).as_str(),
        Some(cap.to_string().as_str())
    );
    assert_eq!(
        field(&limits, &["load", "open", "used"]).as_str(),
        Some(k.house.open_profit.to_string().as_str())
    );
    assert_eq!(
        field(&limits, &["load", "tableOpen", "cap"]).as_str(),
        Some(
            mine_kernel::num::part(cap, k.params.house.table_open_bps)
                .to_string()
                .as_str()
        )
    );
    // The next daily close is proven too: the house leaf's closed day and the checked rules'
    // genesis and day, the figure the gateway only says.
    let day_ms = k.params.day_epochs * k.params.epoch_ms;
    assert_eq!(
        field(&limits, &["dayMs"]).as_str(),
        Some(day_ms.to_string().as_str())
    );
    assert_eq!(k.house.closed, k.day);
    assert_eq!(
        field(&limits, &["nextCloseMs"]).as_str(),
        Some(
            (k.params.genesis_ms + (k.house.closed + 1) * day_ms)
                .to_string()
                .as_str()
        )
    );
    // Both headrooms, A1 at 2% and at the long shots' 0.5%, are the kernel's.
    for (name, long) in [("headroom", false), ("longHeadroom", true)] {
        assert_eq!(
            field(&limits, &[name]).as_str(),
            Some(
                mine_kernel::house::headroom(k, mine_house::games::ROULETTE, long)
                    .to_string()
                    .as_str()
            ),
            "{name}"
        );
    }
    assert!(
        mine_kernel::house::headroom(k, mine_house::games::ROULETTE, true)
            < mine_kernel::house::headroom(k, mine_house::games::ROULETTE, false),
        "with nothing open the long shots' room is the smaller"
    );
    // An exposure reply that does not prove is no figure at all, never "no exposure".
    let mut forged = Json::parse(&reply(&world, &exposure_key)).unwrap();
    if let Json::Obj(ref mut m) = forged {
        m.insert("proof".into(), Json::from("00"));
    }
    let bad = page.casino_limits(100, &reply(&world, &bank_key), &forged.canonical());
    assert_eq!(field(&bad, &["status"]).as_str(), Some("bad"), "{bad}");
    assert!(field(&bad, &["largest"]).as_arr().is_none());
    // Nor does a reply for another key stand in for the exposure.
    let wrong = page.casino_limits(100, &reply(&world, &bank_key), &reply(&world, &bank_key));
    assert_ne!(
        field(&wrong, &["status"]).as_str(),
        Some("proven"),
        "{wrong}"
    );

    // A claim with nothing accrued is signed and refused by the kernel, in the general lane.
    let nonce = world.sim.chain.kernel.accounts[&mine_kernel::AccountId(address)].nonce;
    let claim = tx_of(&page.house_claim(nonce));
    assert_eq!(claim.call, Call::Kernel(mine_kernel::TxBody::HouseClaim));
    assert_eq!(claim.call.lane(), mine_node::types::Lane::General);
}

/// The casino's chain extras from a page (`docs/build/HOUSE-API.md`, "The page"): a gift to the
/// Hearth, a take capped by the day's C, a gift of glow and a tip at a casino game, each signed in
/// the chain's own bytes and landed; the account's casino day, the Hearth, a pool and a presence
/// believed only from proven leaves at one height.
#[test]
fn a_page_gives_and_takes_at_the_hearth_glows_and_tips_and_reads_its_day_from_proven_leaves() {
    use mine_kernel::{AccountId, MINE};
    let mut world = World::new(local());
    let key = world.sim.local.player_key(3);
    let other = world.sim.local.player_key(2);
    let me = AccountId(key_of(&key.public_key()));
    let them = AccountId(key_of(&other.public_key()));
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let step = |world: &mut World, page: &mut Page, txs: Vec<Tx>| {
        let message = block_message(&world.step(txs, true), &sub);
        page.block(&message.canonical());
    };
    step(&mut world, &mut page, Vec::new());
    let nonce = |world: &World| world.sim.chain.kernel.accounts[&me].nonce;

    // A gift of 5 MINE to the Hearth.
    let tx = tx_of(
        &page
            .hearth_give(&(5 * MINE).to_string(), nonce(&world))
            .unwrap(),
    );
    assert!(
        matches!(tx.call, Call::Kernel(mine_kernel::TxBody::HearthGive { amount }) if amount == 5 * MINE)
    );
    step(&mut world, &mut page, vec![tx]);
    assert_eq!(world.sim.chain.kernel.hearth.balance, 5 * MINE);

    // Books on 00 at 1 MINE until the account is down on the day, the other player at the
    // same game beside it.
    let bets = r#"[{"kind":37,"amount":"1000000000000000000"}]"#;
    let theirs = Call::HouseBet(mine_house::HouseBet {
        hand: None,
        game: mine_house::games::ROULETTE,
        bets: vec![mine_house::Bet {
            kind: 0,
            amount: MINE,
        }],
    });
    for _ in 0..10 {
        let mine_tx = tx_of(&page.house_bet(100, bets, nonce(&world)).unwrap());
        let mut txs = world.sim.sign(vec![(&other, theirs.clone())]);
        txs.insert(0, mine_tx);
        step(&mut world, &mut page, txs);
        for _ in 0..3 {
            step(&mut world, &mut page, Vec::new());
        }
        let t = mine_kernel::hearth::today(&world.sim.chain.kernel, &me);
        if t.returned < t.staked {
            break;
        }
    }
    // The day, the house and the Hearth proven at one height: down, its C paid, what it may take.
    let k = |page: &Page, kind: &str| page.casino_key(kind, 0, "").unwrap();
    let (bank_k, day_k, hearth_k) = (k(&page, "bank"), k(&page, "day"), k(&page, "hearth"));
    let day = page.casino_day(
        "",
        &reply(&world, &bank_k),
        &reply(&world, &day_k),
        &reply(&world, &hearth_k),
    );
    assert_eq!(field(&day, &["status"]).as_str(), Some("proven"), "{day}");
    let t = mine_kernel::hearth::today(&world.sim.chain.kernel, &me);
    assert_eq!(
        field(&day, &["day", "cost"]).as_str(),
        Some(t.cost.to_string().as_str())
    );
    let may = mine_kernel::hearth::due(&t).min(5 * MINE);
    assert_eq!(
        field(&day, &["mayTake"]).as_str(),
        Some(may.to_string().as_str())
    );
    assert!(may > 0 && may <= t.cost);
    // A take lands what the day allows.
    let before = world.sim.chain.kernel.accounts[&me].mine;
    let tx = tx_of(&page.hearth_take(nonce(&world)));
    step(&mut world, &mut page, vec![tx]);
    assert_eq!(world.sim.chain.kernel.accounts[&me].mine, before + may);

    // Both are present at Roulette: a gift of glow, free, and a tip tagged with the game.
    let tx = tx_of(&page.house_glow(&hex(&them.0), 100, 7).unwrap());
    assert!(matches!(tx.call, Call::HouseGlow(g) if g.to == them && g.seq == 7));
    step(&mut world, &mut page, vec![tx]);
    assert_eq!(world.sim.chain.houses.gifts(&me, &them).count, 1);
    let gifts_k = page
        .casino_key("gifts", 0, &format!("{}{}", hex(&me.0), hex(&them.0)))
        .unwrap();
    let gifts = page.read_casino(
        "gifts",
        0,
        &format!("{}{}", hex(&me.0), hex(&them.0)),
        &reply(&world, &gifts_k),
    );
    assert_eq!(
        field(&gifts, &["leaf", "count"]).as_str(),
        Some("1"),
        "{gifts}"
    );
    let tx = tx_of(
        &page
            .house_tip(&hex(&them.0), 100, &MINE.to_string(), nonce(&world))
            .unwrap(),
    );
    let Call::Kernel(mine_kernel::TxBody::Transfer { tag, .. }) = tx.call else {
        panic!("a transfer")
    };
    assert_eq!(
        mine_house::state::tip_game(tag),
        Some(mine_house::games::ROULETTE)
    );
    let theirs_before = world.sim.chain.kernel.accounts[&them].mine;
    step(&mut world, &mut page, vec![tx]);
    assert_eq!(
        world.sim.chain.kernel.accounts[&them].mine,
        theirs_before + MINE
    );

    // Presence and a pool, proven: Roulette has no pool, so the pool is proven absent.
    let presence_k = k(&page, "presence");
    let presence = page.read_casino("presence", 0, "", &reply(&world, &presence_k));
    assert_eq!(
        field(&presence, &["leaf", "game"]).as_int(),
        Some(100),
        "{presence}"
    );
    let pool_k = page.casino_key("pool", 100, "").unwrap();
    let pool = page.casino_jackpot(100, &MINE.to_string(), &reply(&world, &pool_k));
    assert_eq!(field(&pool, &["status"]).as_str(), Some("proven"), "{pool}");
    assert_eq!(field(&pool, &["pool"]), Json::Null);
    // A reply for another key is refused.
    assert_eq!(
        field(
            &page.casino_day(
                "",
                &reply(&world, &bank_k),
                &reply(&world, &bank_k),
                &reply(&world, &hearth_k)
            ),
            &["status"]
        )
        .as_str(),
        Some("bad")
    );
}

#[test]
fn a_page_climbs_evermore_reads_the_stair_from_its_proven_leaf_and_steps_off() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(2);
    let address = key_of(&key.public_key());
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let step = |world: &mut World, page: &mut Page, txs: Vec<Tx>| {
        let message = block_message(&world.step(txs, true), &sub);
        page.block(&message.canonical());
    };
    step(&mut world, &mut page, Vec::new());
    // The empty cycle is proven even before the first book exists.
    let cycle_key = page.casino_key("cycle", 103, "").unwrap();
    let mut gateway = Json::parse(&reply(&world, &cycle_key)).unwrap();
    if let Json::Obj(ref mut fields) = gateway {
        fields.insert("timeMs".into(), Json::from("1"));
    }
    let cycle = page.read_casino("cycle", 103, "", &gateway.canonical());
    assert_eq!(field(&cycle, &["status"]).as_str(), Some("proven"));
    assert_eq!(field(&cycle, &["leaf", "is"]).as_str(), Some("waiting"));
    let time = world.sim.time_ms.to_string();
    assert_eq!(field(&cycle, &["timeMs"]).as_str(), Some(time.as_str()));
    // Every tread keeps its bet, followed by the fall bets and manual stake.
    let cat = Json::parse(&Page::casino_catalogue(103)).unwrap();
    let rows = cat.get("bets").unwrap().as_arr().unwrap();
    assert_eq!(rows.len(), 239);
    assert_eq!(
        rows[0].get("label").and_then(Json::as_str),
        Some("Step off at ×1.03")
    );
    assert_eq!(rows[232].get("edge").and_then(Json::as_str), Some("3/100"));
    // Played by hand: the manual stake has its own kind.
    let bets = r#"[{"kind":239,"amount":"2000000000000000000"}]"#;
    let nonce = world.sim.chain.kernel.accounts[&mine_kernel::AccountId(address)].nonce;
    let tx = tx_of(&page.house_bet(103, bets, nonce).unwrap());
    step(&mut world, &mut page, vec![tx]);
    let id = world.sim.chain.kernel.house.next_round - 1;
    let cycle = page.read_casino("cycle", 103, "", &reply(&world, &cycle_key));
    assert_eq!(field(&cycle, &["status"]).as_str(), Some("proven"));
    assert_eq!(field(&cycle, &["leaf", "is"]).as_str(), Some("open"));
    let time = world.sim.time_ms.to_string();
    assert_eq!(field(&cycle, &["timeMs"]).as_str(), Some(time.as_str()));
    let deadline = (world.sim.time_ms + 5_000).to_string();
    assert_eq!(
        field(&cycle, &["leaf", "untilMs"]).as_str(),
        Some(deadline.as_str())
    );
    assert_eq!(
        field(&cycle, &["leaf", "shared"]).as_str(),
        Some(id.to_string().as_str())
    );
    // A refused early step-off advances the sequence visible in the proven book.
    let early = tx_of(&page.house_act(id, 0, 0));
    step(&mut world, &mut page, vec![early]);
    let round_key = page.casino_key("round", id, "").unwrap();
    let round = page.read_casino("round", id, "", &reply(&world, &round_key));
    assert_eq!(field(&round, &["status"]).as_str(), Some("proven"));
    assert_eq!(field(&round, &["leaf", "step"]).as_int(), Some(1));
    // The stair, proven, until it climbs: the round's leaf names it, the ladder's leaf has the
    // treads held so far and nothing of the treads to come.
    let mut stood = None;
    for _ in 0..80 {
        step(&mut world, &mut page, Vec::new());
        let k = page.casino_key("shared", id, "").unwrap();
        let sh = page.read_casino("shared", id, "", &reply(&world, &k));
        assert_eq!(field(&sh, &["status"]).as_str(), Some("proven"), "{sh}");
        let stage = field(&sh, &["leaf", "stage", "is"]);
        let rung = field(&sh, &["leaf", "rung"]).as_int().unwrap();
        if stage.as_str() == Some("ended") {
            break;
        }
        if stage.as_str() == Some("climb") && rung >= 1 {
            stood = Some(rung);
            break;
        }
    }
    let Some(_) = stood else {
        // The stair fell at its first tread: the book's record says so.
        let recent_key = page.casino_key("recent", 0, "").unwrap();
        let recent = page.read_casino("recent", 0, "", &reply(&world, &recent_key));
        let record = field(&recent, &["leaf"]).as_arr().unwrap()[0].clone();
        assert_eq!(
            record.get("returns").unwrap().as_arr().unwrap()[0].as_str(),
            Some("0")
        );
        return;
    };
    // The step-off, signed by the page: it settles in the block it lands in.
    let round = page.read_casino("round", id, "", &reply(&world, &round_key));
    assert_eq!(field(&round, &["status"]).as_str(), Some("proven"));
    let next_step = u32::try_from(field(&round, &["leaf", "step"]).as_int().unwrap()).unwrap();
    let tx = tx_of(&page.house_act(id, next_step, 0));
    step(&mut world, &mut page, vec![tx]);
    let landed = world.sim.chain.houses.shared(id).map(|s| s.rung).unwrap();
    assert!(
        world.sim.chain.houses.round(id).is_none(),
        "stepped off and settled"
    );
    let record = world
        .sim
        .chain
        .houses
        .recent(&mine_kernel::AccountId(address))[0]
        .clone();
    let worth = mine_house::games::evermore::worth(landed).unwrap();
    // It counted at the tread it landed on, unless the stair fell under it in that block.
    let back = record.returns[0];
    assert!(
        back == 2 * mine_kernel::MINE * u128::from(worth) / 100 || back == 0,
        "{back}"
    );
}

/// The proofs and keys review: the page learns what a passkey may grant a session key at once
/// from proven leaves alone (the kernel's globals leaf for the ladder, the checked rules for the
/// prompt's lowest buy-ins), equal to the kernel's `prompt_ceilings`, and the page's own grant
/// of 10,000 MINE a day is within it at genesis. Once the ladder moves the ceiling falls tenfold,
/// so a page that asked for a fixed 10,000 would be refused `OverCeiling`: it asks for at most
/// what this read says.
#[test]
fn the_page_reads_the_passkey_ceiling_from_proven_leaves() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(3);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let message = block_message(&world.step(Vec::new(), true), &sub);
    page.block(&message.canonical());
    let globals = hex(&mine_node::exec::globals_key());
    let read = page.prompt_ceilings(&reply(&world, &globals));
    assert_eq!(field(&read, &["status"]).as_str(), Some("proven"), "{read}");
    let (limit, tips) = world.sim.chain.kernel.prompt_ceilings();
    assert_eq!(
        field(&read, &["limit"]).as_str(),
        Some(limit.to_string().as_str())
    );
    assert_eq!(
        field(&read, &["tips"]).as_str(),
        Some(tips.to_string().as_str())
    );
    assert!(
        limit >= 10_000 * mine_kernel::MINE,
        "the page's grant is within it at genesis"
    );
    // A forged leaf does not prove.
    let mut forged = Json::parse(&reply(&world, &globals)).unwrap();
    if let Json::Obj(m) = &mut forged {
        m.insert("leaf".into(), Json::from("00"));
    }
    let bad = page.prompt_ceilings(&forged.canonical());
    assert_ne!(field(&bad, &["status"]).as_str(), Some("proven"), "{bad}");
    // Each moved ladder is committed under a certified root before the page reads it.
    for moves in 0..4u8 {
        world.sim.chain.kernel.ladder.moves = moves;
        let message = block_message(&world.step(Vec::new(), true), &sub);
        page.block(&message.canonical());
        let read = page.prompt_ceilings(&reply(&world, &globals));
        let kernel = &world.sim.chain.kernel;
        let (limit, tips) = kernel.prompt_ceilings();
        assert_eq!(field(&read, &["status"]).as_str(), Some("proven"), "{read}");
        assert_eq!(field(&read, &["moves"]).as_int(), Some(i64::from(moves)));
        assert_eq!(
            field(&read, &["limit"]).as_str(),
            Some(limit.to_string().as_str())
        );
        assert_eq!(
            field(&read, &["tips"]).as_str(),
            Some(tips.to_string().as_str())
        );
        assert_eq!(
            field(&read, &["lowestBuyIn"]).as_str(),
            Some(kernel.buy_in(0).unwrap().to_string().as_str())
        );
    }
}

/// Ridge's hand from a page: a book opens the hand, its leaf proven with its story; a signed join
/// lands in it; a joined book with a press replays in the page by the chain's rules.
#[test]
fn a_page_reads_a_ridge_hand_from_its_proven_leaf_and_joins_it() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(1);
    let address = key_of(&key.public_key());
    let who = mine_kernel::AccountId(address);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let step = |world: &mut World, page: &mut Page, txs: Vec<Tx>| {
        let message = block_message(&world.step(txs, true), &sub);
        page.block(&message.canonical());
    };
    step(&mut world, &mut page, Vec::new());
    // A Don't Pass and BEACONS: a hand that lasts to its seven-out.
    let bets =
        r#"[{"kind":1,"amount":"1000000000000000000"},{"kind":36,"amount":"1000000000000000000"}]"#;
    let nonce = world.sim.chain.kernel.accounts[&who].nonce;
    let tx = tx_of(&page.house_bet(102, bets, nonce).unwrap());
    step(&mut world, &mut page, vec![tx]);
    let hand = world.sim.chain.kernel.house.next_round - 1;
    for _ in 0..3 {
        step(&mut world, &mut page, Vec::new());
    }
    let k = page.casino_key("hand", hand, "").unwrap();
    assert_eq!(
        parse_hex(&k).unwrap(),
        mine_node::exec::house_key(&mine_house::state::hand_key(hand))
    );
    let read = page.read_casino("hand", hand, "", &reply(&world, &k));
    assert_eq!(field(&read, &["status"]).as_str(), Some("proven"), "{read}");
    assert_eq!(
        field(&read, &["leaf", "id"]).as_str(),
        Some(hand.to_string().as_str())
    );
    let rolls = field(&read, &["leaf", "story", "rolls"]);
    assert_eq!(rolls.as_arr().map(|r| r.len()), Some(1), "the come-out");
    let h = world.sim.chain.houses.hand(hand).unwrap().clone();
    assert_eq!(
        field(&read, &["leaf", "beganHeight"]).as_str(),
        Some(h.began_height.to_string().as_str())
    );
    // A signed join of the hand: a book with the hand, landed in it.
    let nonce = world.sim.chain.kernel.accounts[&who].nonce;
    let join = r#"[{"kind":4,"amount":"1000000000000000000"}]"#;
    let tx = tx_of(&page.house_join(102, hand, join, nonce).unwrap());
    assert!(matches!(&tx.call, Call::HouseBet(b) if b.hand == Some(hand)));
    step(&mut world, &mut page, vec![tx]);
    let h = world.sim.chain.houses.hand(hand).unwrap().clone();
    assert_eq!(h.rounds.len(), 2, "the Field joined the hand");
    // A YES 6 PRESSING joined on a point of 5, won on a 6, pressed, then lost to the seven-out:
    // the page replays it as the chain does, the press kept aside.
    let pressing = r#"[{"kind":48,"amount":"6000000000000000000"}]"#;
    // Roll bytes, 6 (a - 1) + (b - 1): 1 + 5, 1 + 4, 3 + 4.
    let (six, five, seven) = (4u8, 3u8, 15u8);
    let shown = hex(&[
        mine_house::games::craps::JOIN,
        five,
        mine_house::games::craps::JOIN,
        six,
    ]);
    let won = Json::parse(&Page::casino_craps(pressing, &shown)).unwrap();
    assert_eq!(won.get("joined").and_then(Json::as_int), Some(1));
    assert_eq!(won.get("mayPress"), Some(&Json::Bool(true)));
    let shown = hex(&[
        mine_house::games::craps::JOIN,
        five,
        mine_house::games::craps::JOIN,
        six,
        mine_house::games::craps::PRESS,
        seven,
    ]);
    let lost = Json::parse(&Page::casino_craps(pressing, &shown)).unwrap();
    let lamp = &lost.get("lamps").unwrap().as_arr().unwrap()[0];
    assert_eq!(lamp.get("presses").and_then(Json::as_int), Some(1));
    // 6 won 7, 13 back, all pressed (under 24): nothing kept, lost on the 7.
    assert_eq!(
        lamp.get("stake").and_then(Json::as_str),
        Some("13000000000000000000")
    );
    assert_eq!(lamp.get("gross").and_then(Json::as_str), Some("0"));
    assert_eq!(
        field(&lost.canonical(), &["story", "sevenOut"]),
        Json::Bool(true)
    );
}
