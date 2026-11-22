//! A page against a chain driven in one process, every block certified by the first term's real
//! shares and streamed through a real hub. What the page is told is then bent, one thing at a
//! time, to show what it believes and what it does not.
use commonware_cryptography::Signer as _;
use mine_core::{hex, parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_kernel::Lobby;
use mine_node::types::{key_of, Tx};
use mine_web::{
    harness::{key_hex, local, play_heat, Others, World},
    page::Page,
    session::{check_view, hold_key, Gate},
};

fn field<'a>(json: &'a Json, path: &[&str]) -> &'a Json {
    path.iter()
        .fold(json, |at, key| at.get(key).unwrap_or(&Json::Null))
}

fn blocks(answer: &str) -> Vec<Json> {
    let answer = Json::parse(answer).unwrap();
    assert_eq!(
        field(&answer, &["status"]).as_str(),
        Some("final"),
        "{answer:?}"
    );
    field(&answer, &["blocks"]).as_arr().unwrap().to_vec()
}

fn set(json: &mut Json, path: &[&str], value: Json) {
    let (last, rest) = path.split_last().unwrap();
    let mut at = json;
    for key in rest {
        let Json::Obj(map) = at else {
            panic!("not an object")
        };
        at = map.get_mut(*key).unwrap();
    }
    let Json::Obj(map) = at else {
        panic!("not an object")
    };
    map.insert((*last).to_string(), value);
}

#[test]
fn a_page_plays_a_whole_heat_and_is_paid_what_it_worked_out_from_proven_state() {
    for uncertified in [0, 5] {
        let played = play_heat(uncertified);
        let stats = Json::parse(&played.page.stats()).unwrap();
        // Every block the gateway streamed was taken, and nothing in any of them failed to hold.
        assert_eq!(field(&stats, &["bad"]).as_int(), Some(0));
        let finals = played.blocks.len() as i64;
        let certificates = field(&stats, &["certificates"]).as_int().unwrap();
        if uncertified == 0 {
            assert_eq!(certificates, finals);
        } else {
            assert!(
                certificates < finals,
                "some blocks were final by a descendant"
            );
        }
        let heights: Vec<i64> = played
            .blocks
            .iter()
            .map(|b| field(b, &["height"]).as_int().unwrap())
            .collect();
        assert!(
            heights.windows(2).all(|w| w[1] == w[0] + 1),
            "in order, none missed"
        );
        for block in &played.blocks {
            assert_eq!(
                field(block, &["faults"]).as_arr().unwrap().len(),
                0,
                "{block:?}"
            );
        }
        // One buy-in, an opening a round, two seals and a reveal each spin the page played: all
        // carried out, and each verdict read from proven state, not from a receipt.
        let verdicts: Vec<&Json> = played
            .blocks
            .iter()
            .flat_map(|b| field(b, &["mine"]).as_arr().unwrap())
            .collect();
        assert_eq!(played.carried, (verdicts.len(), 0));
        let count = |kind: &str| {
            verdicts
                .iter()
                .filter(|v| field(v, &["kind"]).as_str() == Some(kind))
                .count()
        };
        assert_eq!(count("enter"), 1);
        assert!(count("open") >= 8, "{}", count("open"));
        assert!(count("reveal") >= 8, "{}", count("reveal"));
        assert_eq!(count("act"), 2 * count("reveal"));
        assert_eq!(
            count("enter") + count("open") + count("act") + count("reveal"),
            verdicts.len()
        );
        for kind in ["enter", "open", "act", "reveal"] {
            let of_kind: Vec<_> = verdicts
                .iter()
                .filter(|v| field(v, &["kind"]).as_str() == Some(kind))
                .collect();
            assert!(
                of_kind
                    .iter()
                    .all(|v| field(v, &["proven"]).as_bool() == Some(true)),
                "{kind} verdicts are proven: {of_kind:?}"
            );
        }
        // The view was shown in every block that proved the table.
        let shown = played
            .blocks
            .iter()
            .filter(|b| !field(b, &["view"]).is_null())
            .count();
        let proven = played
            .blocks
            .iter()
            .filter(|b| field(b, &["table", "present"]).as_bool() == Some(true))
            .count();
        assert_eq!(shown, proven);
        assert!(proven > 300, "a heat is minutes of blocks 200 ms apart");
        // The settlement: what the page worked out it is owed, from the last proven leaf, is
        // what the proven balance changed by in the settling block, and is what the kernel paid.
        let settled = played
            .blocks
            .iter()
            .map(|b| field(b, &["settled"]))
            .find(|s| !s.is_null())
            .expect("the page saw the heat settle");
        let owed: u128 = field(settled, &["owed"]).as_str().unwrap().parse().unwrap();
        assert_eq!(
            field(settled, &["change"]).as_str(),
            Some(owed.to_string().as_str())
        );
        let buy_in: u128 = played.page.buy_in(0).unwrap().parse().unwrap();
        let (before, after) = played.balance;
        assert_eq!(after + buy_in - owed, before);
        // And it is what the gateway's own event said, which the page did not need.
        let said = played
            .blocks
            .iter()
            .flat_map(|b| field(b, &["events"]).as_arr().unwrap())
            .filter_map(|e| e.as_arr()?.get(1))
            .find(|e| field(e, &["t"]).as_str() == Some("settled"))
            .expect("the gateway said so too");
        assert_eq!(field(said, &["split"]), field(settled, &["split"]));
        assert_eq!(field(said, &["scores"]), field(settled, &["scores"]));
        assert_eq!(field(said, &["penalties"]), field(settled, &["penalties"]));
    }
}

/// A world with eight players seated and the page (player 0) following its table, a few blocks
/// into the first round.
struct Seated {
    world: World,
    page: Page,
    others: Others,
    seat: usize,
    table: u64,
}

impl Seated {
    fn subscription(&self) -> Subscription {
        Subscription {
            on: true,
            table: Some(self.table),
            seat: Some(self.seat),
            full: true,
            proofs: true,
            presence: false,
            watch: self.page.0.watch(),
        }
    }

    /// The next block's message for the page, with the others playing their script.
    fn next(&mut self, mine: Vec<Tx>) -> Json {
        let mut txs = mine;
        txs.extend(self.others.play(&mut self.world.sim, self.table));
        let published = self.world.step(txs, true);
        block_message(&published, &self.subscription())
    }
}

fn seated() -> Seated {
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = |page: &Page| Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let init = block_message(&world.step(Vec::new(), true), &sub(&page));
    blocks(&page.block(&init.canonical()));
    let others = Others::new((1..8).map(|i| (world.sim.local.player_key(i), 0)).collect());
    let nonce = world.sim.chain.kernel.accounts
        [&mine_kernel::AccountId(key_of(&player.public_key()))]
        .nonce;
    let enter = Json::parse(&page.enter(0, nonce)).unwrap();
    let enter = Tx::decode(&parse_hex(field(&enter, &["tx"]).as_str().unwrap()).unwrap()).unwrap();
    let mut txs = vec![enter];
    txs.extend(others.enter(&world.sim));
    let first = block_message(&world.step(txs, true), &sub(&page));
    let taken = blocks(&page.block(&first.canonical()));
    // The buy-in is proven held.
    let verdict = &field(&taken[0], &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("enter"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    let second = block_message(&world.step(Vec::new(), true), &sub(&page));
    blocks(&page.block(&second.canonical()));
    let table = world.sim.table_of(&player).expect("eight were seated");
    page.follow(&table.to_string()).unwrap();
    let seat = world
        .sim
        .chain
        .tables
        .table(table)
        .unwrap()
        .seat_of(&mine_kernel::AccountId(key_of(&player.public_key())))
        .unwrap();
    let mut s = Seated {
        world,
        page,
        others,
        seat,
        table,
    };
    let message = s.next(Vec::new());
    let taken = blocks(&s.page.block(&message.canonical()));
    assert_eq!(field(&taken[0], &["seat"]).as_int(), Some(seat as i64));
    s
}

/// Run on until the table's proven stage is the opening of a round; returns that block's
/// message, not yet shown to the page.
fn until_opening(s: &mut Seated) -> Json {
    for _ in 0..200 {
        let message = s.next(Vec::new());
        let stage = s.world.sim.chain.tables.table(s.table).unwrap().summary();
        if field(&stage, &["stage", "t"]).as_str() == Some("opening") {
            return message;
        }
        blocks(&s.page.block(&message.canonical()));
    }
    panic!("betting never closed");
}

#[test]
fn a_certificate_replayed_for_an_older_block_is_not_reported_again() {
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let sub = Subscription {
        on: true,
        full: true,
        watch: page.0.watch(),
        ..Subscription::default()
    };
    let older_block = world.step(Vec::new(), true);
    let older = block_message(&older_block, &sub);
    let nonce = world.sim.chain.kernel.accounts
        [&mine_kernel::AccountId(key_of(&player.public_key()))]
        .nonce;
    let enter = world
        .sim
        .sign(vec![(&player, world.sim.enter(&player, 0, nonce))])
        .pop()
        .unwrap();
    let newer_block = world.step(vec![enter], true);
    let newer = block_message(&newer_block, &sub);

    let taken = blocks(&page.block(&newer.canonical()));
    assert_eq!(taken.len(), 1);
    assert_eq!(
        field(&taken[0], &["height"]).as_int(),
        Some(older_block.block.height as i64 + 1)
    );
    let again = Json::parse(&page.block(&older.canonical())).unwrap();
    assert_eq!(field(&again, &["status"]).as_str(), Some("final"));
    assert!(
        field(&again, &["blocks"]).as_arr().unwrap().is_empty(),
        "an older certificate is not a new final block: {again:?}"
    );
    let (height, account) = page.0.account().unwrap();
    assert_eq!(height, newer_block.block.height);
    assert_eq!(account.nonce, nonce + 1);
}

#[test]
fn a_seat_opens_only_the_round_its_proven_leaf_shows_open() {
    let mut s = seated();
    // While betting is open, a gateway says round 0 is opening, and then round 3: in the
    // summary it sends beside the view, which the page does not read for this, and in the leaf
    // itself, which then no longer matches its proof.
    let honest = s.next(Vec::new());
    let opening = Json::obj([
        ("t", Json::from("opening")),
        ("round", Json::Int(3)),
        ("until", Json::Int(1 << 40)),
    ]);
    let mut said = honest.clone();
    set(&mut said, &["table", "summary", "stage"], opening.clone());
    set(&mut said, &["table", "summary", "round"], Json::Int(3));
    let taken = blocks(&s.page.block(&said.canonical()));
    assert_eq!(field(&taken[0], &["submit"]).as_arr().unwrap().len(), 0);

    let mut s = seated();
    let honest = s.next(Vec::new());
    let leaf = parse_hex(field(&honest, &["leaf"]).as_str().unwrap()).unwrap();
    let mut forged = Json::parse(std::str::from_utf8(&leaf).unwrap()).unwrap();
    set(&mut forged, &["summary", "stage"], opening);
    set(&mut forged, &["summary", "round"], Json::Int(3));
    let mut lie = honest.clone();
    set(
        &mut lie,
        &["leaf"],
        Json::from(hex(forged.canonical().as_bytes())),
    );
    let taken = blocks(&s.page.block(&lie.canonical()));
    assert_eq!(field(&taken[0], &["submit"]).as_arr().unwrap().len(), 0);
    assert_eq!(
        field(&taken[0], &["faults"]).as_arr().unwrap()[0].as_str(),
        Some("the table's proof does not hold")
    );
    assert!(
        field(&taken[0], &["view"]).is_null(),
        "nothing is shown on a leaf that is not proven"
    );

    // The honest opening of round 0 is opened, once, with the link of round 0 and no other.
    let mut s = seated();
    let message = until_opening(&mut s);
    let taken = blocks(&s.page.block(&message.canonical()));
    let submit = field(&taken[0], &["submit"]).as_arr().unwrap();
    assert_eq!(submit.len(), 1);
    assert_eq!(field(&submit[0], &["kind"]).as_str(), Some("open"));
    assert_eq!(field(&submit[0], &["number"]).as_int(), Some(0));
    // The same block shown again is not final again, and opens nothing again.
    let again = Json::parse(&s.page.block(&message.canonical())).unwrap();
    assert!(field(&again, &["blocks"])
        .as_arr()
        .is_none_or(|b| b
            .iter()
            .all(|b| field(b, &["submit"]).as_arr().unwrap().is_empty())));
    // The link reaches the chain and the page reads that from the leaf.
    let open =
        Tx::decode(&parse_hex(field(&submit[0], &["tx"]).as_str().unwrap()).unwrap()).unwrap();
    let message = s.next(vec![open]);
    let taken = blocks(&s.page.block(&message.canonical()));
    let verdict = &field(&taken[0], &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["kind"]).as_str(), Some("open"));
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
}

#[test]
fn the_gate_moves_one_round_at_a_time_and_stops_at_the_games_count() {
    let mut gate = Gate::default();
    gate.limit(6);
    gate.observe(0);
    // A later round is not opened because the table is said to be in it.
    assert!(!gate.take(3, 3));
    assert!(!gate.take(1, 1));
    // Nor the right round while the table is in another.
    assert!(!gate.take(0, 1));
    assert!(gate.take(0, 0));
    assert!(!gate.take(0, 0), "once");
    for round in 1..6 {
        gate.observe(round);
        assert!(gate.take(round, round));
    }
    // A heat of six rounds opens six times, whatever a seventh round is said to be.
    gate.observe(6);
    assert!(!gate.take(6, 6));
    // A seat that comes to a heat in its third round starts there.
    let mut late = Gate::default();
    late.limit(6);
    late.observe(2);
    assert!(!late.take(1, 1));
    assert!(late.take(2, 2));
    // It follows the table one round at a time: a table two rounds on at once is not followed,
    // and a round whose opening it did not see is passed when the next one comes.
    late.observe(5);
    assert!(!late.take(5, 5));
    late.observe(4);
    assert!(late.take(4, 4));
}

#[test]
fn a_receipt_the_proven_state_does_not_bear_out_is_not_believed() {
    let mut s = seated();
    // A tap of lantern 1 on a spot: in the sealed spin it goes out as a seal.
    let bet = |page: &mut Page, target: &str| {
        let action = format!("{{\"type\":\"{target}\",\"worth\":1}}");
        let signed = Json::parse(&page.act(&action).unwrap()).unwrap();
        Tx::decode(&parse_hex(field(&signed, &["tx"]).as_str().unwrap()).unwrap()).unwrap()
    };
    // An honest block: the seal was taken, and the page reads that from the state.
    let tx = bet(&mut s.page, "low");
    let message = s.next(vec![tx]);
    let taken = blocks(&s.page.block(&message.canonical()));
    let verdict = &field(&taken[0], &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
    // A tap the game would refuse (a spot the board does not have) is refused on the page with
    // the game's reason, and nothing goes out: a seal would hide it until the reveal.
    assert!(s.page.act("{\"type\":\"nowhere\",\"worth\":1}").is_err());
    // A gateway that calls a taken seal refused: the state says otherwise, so the receipt is
    // passed on as unproven.
    let tx = bet(&mut s.page, "high");
    let mut message = s.next(vec![tx]);
    // The page's bet is the block's first transaction.
    let Json::Arr(mut receipts) = field(&message, &["txs"]).clone() else {
        panic!()
    };
    let Json::Arr(one) = &mut receipts[0] else {
        panic!()
    };
    assert_eq!(one[1], Json::Bool(true));
    one[1] = Json::Bool(false);
    set(&mut message, &["txs"], Json::Arr(receipts));
    let taken = blocks(&s.page.block(&message.canonical()));
    let verdict = &field(&taken[0], &["mine"]).as_arr().unwrap()[0];
    assert_eq!(field(verdict, &["ok"]).as_bool(), Some(false));
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(false));
    // Receipts that are not the block's transactions are a fault, and none is believed.
    let tx = bet(&mut s.page, "odd");
    let mut message = s.next(vec![tx]);
    set(&mut message, &["txs"], Json::Arr(Vec::new()));
    let taken = blocks(&s.page.block(&message.canonical()));
    let verdict = &field(&taken[0], &["mine"]).as_arr().unwrap()[0];
    assert!(field(verdict, &["ok"]).is_null());
    assert_eq!(field(verdict, &["proven"]).as_bool(), Some(false));
    assert_eq!(
        field(&taken[0], &["faults"]).as_arr().unwrap()[0].as_str(),
        Some("the receipts are not the block's transactions")
    );
}

#[test]
fn a_balance_is_the_proven_leafs_and_never_the_figure_a_gateway_spells_out() {
    let mut s = seated();
    let honest = s.next(Vec::new());
    let watched = field(&honest, &["watched"]).as_arr().unwrap().to_vec();
    let leaf = parse_hex(field(&watched[0], &["leaf"]).as_str().unwrap()).unwrap();
    // A leaf that says the account is richer does not match the proof.
    let mut richer = leaf.clone();
    richer[9] ^= 0x40;
    let mut bent = watched.clone();
    set(&mut bent[0], &["leaf"], Json::from(hex(&richer)));
    let mut lie = honest.clone();
    set(&mut lie, &["watched"], Json::Arr(bent));
    let taken = blocks(&s.page.block(&lie.canonical()));
    assert!(field(&taken[0], &["account"]).is_null());
    assert_eq!(
        field(&taken[0], &["faults"]).as_arr().unwrap()[0].as_str(),
        Some("the account's proof does not hold")
    );
    // A proof for another account's leaf under the page's key is no proof of the page's.
    let mut s = seated();
    let honest = s.next(Vec::new());
    let other = key_of(&s.world.sim.local.player_key(3).public_key());
    let other_key = mine_node::exec::account_key(&other);
    let (other_leaf, other_proof) = s.world.sim.chain.prove(&other_key);
    let mut bent = field(&honest, &["watched"]).as_arr().unwrap().to_vec();
    set(
        &mut bent[0],
        &["leaf"],
        Json::from(hex(&other_leaf.unwrap())),
    );
    set(
        &mut bent[0],
        &["proof"],
        Json::from(hex(&other_proof.encode())),
    );
    let mut lie = honest.clone();
    set(&mut lie, &["watched"], Json::Arr(bent));
    let taken = blocks(&s.page.block(&lie.canonical()));
    assert!(field(&taken[0], &["account"]).is_null());
    // The honest one is read from the leaf.
    let mut s = seated();
    let honest = s.next(Vec::new());
    let taken = blocks(&s.page.block(&honest.canonical()));
    let account = &s.world.sim.chain.kernel.accounts
        [&mine_kernel::AccountId(key_of(&s.world.sim.local.player_key(0).public_key()))];
    assert_eq!(
        field(&taken[0], &["account", "mine"]).as_str(),
        Some(account.mine.to_string().as_str())
    );
    assert_eq!(
        field(&taken[0], &["account", "nonce"]).as_int(),
        Some(account.nonce as i64)
    );
}

#[test]
fn a_view_that_differs_from_the_proven_leaf_is_not_shown() {
    let mut s = seated();
    let honest = s.next(Vec::new());
    let leaf = parse_hex(field(&honest, &["leaf"]).as_str().unwrap()).unwrap();
    let leaf = Json::parse(std::str::from_utf8(&leaf).unwrap()).unwrap();
    let view = field(&honest, &["table", "view"]).clone();
    assert_eq!(check_view(&leaf, &view, Some(s.seat)), Ok(()));
    // Another seat's lanterns, a result that has not happened, the pot, a score, a seat's name,
    // a round.
    let left = field(&view, &["table", "left"]).as_arr().unwrap().to_vec();
    let mut fewer = left.clone();
    let other = (s.seat + 1) % 8;
    fewer[other] = Json::arr([8i64]);
    let pot = field(&view, &["table", "pot"]).as_int().unwrap();
    for (path, value) in [
        (vec!["table", "left"], Json::Arr(fewer)),
        (vec!["table", "pockets"], Json::arr([17i64])),
        (vec!["table", "pot"], Json::Int(pot + 200)),
        (vec!["table", "stage"], Json::from("pay")),
        (vec!["heat"], Json::from("999")),
        (vec!["me"], Json::Int(((s.seat + 1) % 8) as i64)),
    ] {
        let mut bent = view.clone();
        set(&mut bent, &path, value);
        assert!(check_view(&leaf, &bent, Some(s.seat)).is_err(), "{path:?}");
        // And the page, shown that view beside the honest leaf and proof, shows nothing.
        let mut fresh = seated();
        let mut lie = fresh.next(Vec::new());
        set(&mut lie, &["table", "view"], bent);
        let taken = blocks(&fresh.page.block(&lie.canonical()));
        assert!(field(&taken[0], &["view"]).is_null(), "{path:?}");
        assert!(!field(&taken[0], &["viewRefused"]).is_null(), "{path:?}");
    }
    let mut scored = view.clone();
    let Json::Obj(map) = &mut scored else {
        panic!()
    };
    let Json::Arr(seats) = map.get_mut("seats").unwrap() else {
        panic!()
    };
    set(&mut seats[2], &["score"], Json::Int(9_000));
    assert!(check_view(&leaf, &scored, Some(s.seat)).is_err());
    let mut named = view.clone();
    let Json::Obj(map) = &mut named else { panic!() };
    let Json::Arr(seats) = map.get_mut("seats").unwrap() else {
        panic!()
    };
    set(&mut seats[2], &["name"], Json::from("0x000000000000"));
    assert!(check_view(&leaf, &named, Some(s.seat)).is_err());
}

#[test]
fn a_block_is_taken_only_with_a_certificate_and_a_held_one_waits_for_its_descendant() {
    let mut s = seated();
    // No certificate: held, and nothing in it is acted on.
    let published = s.world.step(Vec::new(), false);
    let first = block_message(&published, &s.subscription());
    let answer = Json::parse(&s.page.block(&first.canonical())).unwrap();
    assert_eq!(field(&answer, &["status"]).as_str(), Some("held"));
    // Its child's certificate makes both final, in order, each checked against its own root.
    let second = s.next(Vec::new());
    let taken = blocks(&s.page.block(&second.canonical()));
    assert_eq!(taken.len(), 2);
    assert_eq!(
        field(&taken[0], &["height"]).as_int().unwrap() + 1,
        field(&taken[1], &["height"]).as_int().unwrap()
    );
    assert!(taken
        .iter()
        .all(|b| field(b, &["faults"]).as_arr().unwrap().is_empty()));
    assert!(taken
        .iter()
        .all(|b| field(b, &["table", "present"]).as_bool() == Some(true)));
    // A certificate for another block, and a block changed after it was certified, are refused.
    let third = s.next(Vec::new());
    let fourth = s.next(Vec::new());
    let mut swapped = fourth.clone();
    set(
        &mut swapped,
        &["certificate"],
        field(&third, &["certificate"]).clone(),
    );
    let answer = Json::parse(&s.page.block(&swapped.canonical())).unwrap();
    assert_eq!(field(&answer, &["status"]).as_str(), Some("bad"));
    let mut bytes = parse_hex(field(&fourth, &["block"]).as_str().unwrap()).unwrap();
    let at = bytes.len() - 40;
    bytes[at] ^= 1;
    let mut changed = fourth.clone();
    set(&mut changed, &["block"], Json::from(hex(&bytes)));
    let answer = Json::parse(&s.page.block(&changed.canonical())).unwrap();
    assert_eq!(field(&answer, &["status"]).as_str(), Some("bad"));
    // A message with no block's bytes proves nothing.
    let mut bare = fourth.clone();
    let Json::Obj(map) = &mut bare else { panic!() };
    map.remove("block");
    let answer = Json::parse(&s.page.block(&bare.canonical())).unwrap();
    assert_eq!(field(&answer, &["status"]).as_str(), Some("bad"));
}

#[test]
fn the_hold_leafs_key_is_the_chains() {
    let s = seated();
    // After the buy-in was seated the hold is gone; a fresh buy-in by another player is held
    // under the key this crate computes.
    let mut world = s.world;
    let late = world.sim.local.player_key(9);
    let txs = world.sim.sign(vec![(&late, world.sim.enter(&late, 0, 0))]);
    world.step(txs, true);
    let lobby = Lobby { tier: 0, room: 0 };
    let key = hold_key(&lobby, &key_of(&late.public_key()));
    let (leaf, _) = world.sim.chain.prove(&key);
    assert!(leaf.is_some(), "the chain keeps the hold under that key");
    let (none, _) = world.sim.chain.prove(&hold_key(
        &lobby,
        &key_of(&world.sim.local.player_key(10).public_key()),
    ));
    assert!(none.is_none());
}

#[test]
fn a_page_starts_only_from_an_anchor_and_a_key() {
    let world = World::new(local());
    let key = key_hex(&world.sim.local.player_key(0));
    assert!(Page::new(&world.anchor(), &key).is_ok());
    assert!(Page::new("0x00", &key).is_err());
    assert!(Page::new(&world.anchor(), "0x1234").is_err());
    let mut cut = world.anchor();
    cut.truncate(cut.len() - 2);
    assert!(Page::new(&cut, &key).is_err());
    // Another chain's description is refused by a page anchored to this one.
    let mut other = local();
    other.start_ms += 1;
    let other = World::new(other);
    let mut page = Page::new(&world.anchor(), &key).unwrap();
    assert!(page.describe(&other.description().canonical()).is_err());
    assert!(page.describe(&world.description().canonical()).is_ok());
    // The address is the key's public half, as the chain names the account.
    assert_eq!(
        page.address(),
        hex(&key_of(&world.sim.local.player_key(0).public_key()))
    );
    // No action is signed without a proven seat.
    assert!(page
        .act("{\"type\":\"bet\",\"target\":\"low\",\"amount\":200}")
        .is_err());
}

#[test]
fn a_seat_is_not_talked_off_its_table_and_keeps_its_secret() {
    // A gateway names another table for a seat in the middle of a heat. The session stays where
    // its proven leaf seats it, and opens the round when it comes.
    let mut s = seated();
    assert_eq!(s.page.follow(&(s.table + 7).to_string()), Ok(false));
    assert_eq!(s.page.0.table(), Some(s.table));
    let message = until_opening(&mut s);
    let taken = blocks(&s.page.block(&message.canonical()));
    let submit = field(&taken[0], &["submit"]).as_arr().unwrap();
    assert_eq!(
        submit.len(),
        1,
        "the seat still holds its secret and its place"
    );
    assert_eq!(field(&submit[0], &["kind"]).as_str(), Some("open"));

    // Before any leaf has seated it, a session may be pointed at the wrong table and then at
    // the right one: the secret of its buy-in goes with it each time.
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let init = block_message(
        &world.step(Vec::new(), true),
        &Subscription {
            on: true,
            full: true,
            watch: page.0.watch(),
            ..Subscription::default()
        },
    );
    page.block(&init.canonical());
    let mut others = Others::new((1..8).map(|i| (world.sim.local.player_key(i), 0)).collect());
    let enter = Json::parse(&page.enter(0, 0)).unwrap();
    let mut txs =
        vec![Tx::decode(&parse_hex(field(&enter, &["tx"]).as_str().unwrap()).unwrap()).unwrap()];
    txs.extend(others.enter(&world.sim));
    world.step(txs, true);
    world.step(Vec::new(), true);
    let table = world.sim.table_of(&player).unwrap();
    assert_eq!(page.follow(&(table + 7).to_string()), Ok(true));
    assert_eq!(page.follow(&table.to_string()), Ok(true));
    let mut opened = false;
    for _ in 0..200 {
        let txs = others.play(&mut world.sim, table);
        let published = world.step(txs, true);
        let sub = Subscription {
            on: true,
            table: Some(table),
            seat: None,
            full: true,
            proofs: true,
            presence: false,
            watch: page.0.watch(),
        };
        let answer =
            Json::parse(&page.block(&block_message(&published, &sub).canonical())).unwrap();
        // The first block the page sees is not the chain's first, so it is final by its own
        // certificate alone.
        for block in field(&answer, &["blocks"]).as_arr().unwrap_or(&[]) {
            opened |= !field(block, &["submit"]).as_arr().unwrap().is_empty();
        }
        if opened {
            break;
        }
    }
    assert!(
        opened,
        "the secret went with the session to the table its leaf seats it at"
    );
}

#[test]
fn a_release_is_believed_only_from_a_hold_proven_gone_with_no_table_seated() {
    // One buy-in at the lowest tier with nobody else: it waits, and is released after three
    // waits of a minute. A gateway that says "released" early changes nothing.
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let me = hex(&key_of(&player.public_key()));
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let init = block_message(
        &world.step(Vec::new(), true),
        &Subscription {
            on: true,
            full: true,
            watch: page.0.watch(),
            ..Subscription::default()
        },
    );
    page.block(&init.canonical());
    let enter = Json::parse(&page.enter(0, 0)).unwrap();
    let mut txs =
        vec![Tx::decode(&parse_hex(field(&enter, &["tx"]).as_str().unwrap()).unwrap()).unwrap()];
    let mut released_at = None;
    for step in 0..2_000 {
        let outcome = world.sim.block(1_000, std::mem::take(&mut txs));
        let block = world.sim.last.clone().unwrap();
        let published = mine_node::app::Published {
            digest: block.digest(),
            certificate: Some(world.certify(&block)),
            chain: std::sync::Arc::new(world.sim.chain.clone()),
            outcome: std::sync::Arc::new(outcome),
            block: std::sync::Arc::new(block),
        };
        let sub = Subscription {
            on: true,
            full: true,
            watch: page.0.watch(),
            ..Subscription::default()
        };
        let mut message = block_message(&published, &sub);
        let truly = field(&message, &["events"])
            .as_arr()
            .unwrap()
            .iter()
            .any(|e| field(&e.as_arr().unwrap()[1], &["t"]).as_str() == Some("released"));
        if step == 3 {
            // The lie: the event, with nothing in the state behind it.
            let lie = Json::arr([
                Json::Int(-1),
                Json::obj([
                    ("t", Json::from("released")),
                    ("key", Json::from(me.as_str())),
                ]),
            ]);
            set(&mut message, &["events"], Json::Arr(vec![lie]));
        }
        let taken = blocks(&page.block(&message.canonical()));
        let said = field(&taken[0], &["released"]).as_bool().unwrap();
        assert_eq!(said, truly, "block {step}");
        if said {
            released_at = Some(step);
            break;
        }
    }
    assert!(released_at.unwrap() > 100, "three waits of a minute");
}

#[test]
fn a_credit_the_size_of_the_buy_in_is_not_a_release_and_costs_the_seat_nothing() {
    // The page's buy-in is seated in the very block in which someone sends it one MINE: the
    // hold is gone and the balance is back where it was. The page has not been told its table.
    let mut world = World::new(local());
    let player = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&player)).unwrap();
    page.describe(&world.description().canonical()).unwrap();
    let mut others = Others::new((1..8).map(|i| (world.sim.local.player_key(i), 0)).collect());
    let sub = |page: &Page, table: Option<u64>| Subscription {
        on: true,
        table,
        seat: None,
        full: true,
        proofs: table.is_some(),
        presence: false,
        watch: page.0.watch(),
    };
    let init = block_message(&world.step(Vec::new(), true), &sub(&page, None));
    page.block(&init.canonical());
    let enter = Json::parse(&page.enter(0, 0)).unwrap();
    let mut txs =
        vec![Tx::decode(&parse_hex(field(&enter, &["tx"]).as_str().unwrap()).unwrap()).unwrap()];
    txs.extend(others.enter(&world.sim));
    let message = block_message(&world.step(txs, true), &sub(&page, None));
    let taken = blocks(&page.block(&message.canonical()));
    assert_eq!(field(&taken[0], &["released"]).as_bool(), Some(false));
    let donor = world.sim.local.player_key(12);
    let gift = mine_node::types::Call::Kernel(mine_kernel::TxBody::Transfer {
        to: mine_kernel::AccountId(key_of(&player.public_key())),
        asset: mine_kernel::Asset::Mine,
        amount: mine_kernel::MINE,
        tag: 0,
    });
    let txs = world.sim.sign(vec![(&donor, gift)]);
    let message = block_message(&world.step(txs, true), &sub(&page, None));
    let taken = blocks(&page.block(&message.canonical()));
    let table = world.sim.table_of(&player).expect("the eight were seated");
    assert_eq!(
        field(&taken[0], &["released"]).as_bool(),
        Some(false),
        "the hold went because a table was seated, whatever the balance did"
    );
    for _ in 0..3 {
        let message = block_message(&world.step(Vec::new(), true), &sub(&page, None));
        let taken = blocks(&page.block(&message.canonical()));
        assert_eq!(field(&taken[0], &["released"]).as_bool(), Some(false));
    }
    // Told its table at last, the page still holds the secret of its buy-in and opens round 0.
    assert_eq!(page.follow(&table.to_string()), Ok(true));
    let mut opened = false;
    for _ in 0..200 {
        let txs = others.play(&mut world.sim, table);
        let message = block_message(&world.step(txs, true), &sub(&page, Some(table)));
        for block in blocks(&page.block(&message.canonical())) {
            opened |= !field(&block, &["submit"]).as_arr().unwrap().is_empty();
        }
        if opened {
            break;
        }
    }
    assert!(opened, "the seat's secret was kept");
}
