//! Dragon Tiger played by two pages through a gateway they do not trust, with the plays sealed:
//! a tap in a sealed phase goes out as a seal, the page reveals it when the proven leaf opens the
//! window, a page reloaded mid-phase reveals from what it kept, and a page that does not reveal
//! is told its move was withheld.
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{parse_hex, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_node::sim::secret_of;
use mine_node::types::{key_of, Call, Tx};
use mine_table::{games::SKILL_DRAGON_TIGER, link_at, seal_and_reveal, PlayCall, Stage};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};

fn field<'a>(json: &'a Json, path: &[&str]) -> &'a Json {
    path.iter()
        .fold(json, |at, key| at.get(key).unwrap_or(&Json::Null))
}

fn tx_of(signed: &str) -> Tx {
    let json = Json::parse(signed).unwrap();
    Tx::decode(&parse_hex(field(&json, &["tx"]).as_str().unwrap()).unwrap()).unwrap()
}

/// A page, its key, and what the test saw it do.
struct Player {
    key: ed25519::PrivateKey,
    page: Page,
    seat: Option<usize>,
    /// The round it last called in.
    called: Option<i64>,
    /// Its view showed its own call locked during a sealed phase.
    saw_own_call: bool,
    /// The next block reaches it with no proof of the table: its leaf is then stale.
    starve: bool,
    /// It was refused a move on a stale leaf in a sealed phase, and sent nothing.
    refused_stale: bool,
    /// It sent a reveal, and the block's proven verdict on it.
    reveals_sent: usize,
    reveals_in: usize,
    /// What the session said became of each seal: (phase, revealed).
    outcomes: Vec<(i64, bool)>,
}

impl Player {
    fn new(world: &World, index: usize) -> Player {
        let key = world.sim.local.player_key(index);
        let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
        page.describe(&world.description().canonical()).unwrap();
        Player {
            key,
            page,
            seat: None,
            called: None,
            saw_own_call: false,
            starve: false,
            refused_stale: false,
            reveals_sent: 0,
            reveals_in: 0,
            outcomes: Vec::new(),
        }
    }

    fn subscription(&self) -> Subscription {
        Subscription {
            on: true,
            table: self.page.0.table(),
            seat: self.seat,
            full: true,
            proofs: self.page.0.table().is_some(),
            presence: false,
            watch: self.page.0.watch(),
        }
    }
}

/// Six seats played by script: each seals its lowest card on a side in every sealed phase and
/// reveals it.
fn bots(world: &mut World, keys: &[ed25519::PrivateKey], table: u64, seq: &mut u64) -> Vec<Tx> {
    let Some(t) = world.sim.chain.tables.table(table) else {
        return Vec::new();
    };
    let leaf = Json::parse(&String::from_utf8(t.leaf()).unwrap()).unwrap();
    let heat = field(&leaf, &["heat"]).clone();
    let phase = field(&heat, &["phaseIndex"]).as_int().unwrap() as usize;
    let sealed = (mine_table::games::game(SKILL_DRAGON_TIGER)
        .unwrap()
        .sealed_now)(&heat);
    let seals = field(&leaf, &["seals"]).as_arr().unwrap().to_vec();
    let stage = t.stage.clone();
    let mut calls: Vec<(&ed25519::PrivateKey, Call)> = Vec::new();
    for key in keys {
        let Some(seat) = t.seat_of(&mine_kernel::AccountId(key_of(&key.public_key()))) else {
            continue;
        };
        let mine = seals
            .iter()
            .find(|s| field(s, &["seat"]).as_int() == Some(seat as i64));
        let salt = mine_core::keccak256(&[seat as u8, phase as u8]);
        let state = field(&heat, &["state"]);
        let played: Vec<i64> = field(state, &["played"]).as_arr().unwrap()[seat]
            .as_arr()
            .unwrap()
            .iter()
            .filter_map(Json::as_int)
            .collect();
        let tie = !field(state, &["kit", "tie"]).is_null();
        let card = (1..=8).find(|c| tie || !played.contains(c)).unwrap_or(1);
        let side = if seat % 2 == 0 { 'd' } else { 't' };
        let play = mine_core::Action::new(&format!("{side}{card}"));
        let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, &[play]);
        if let Stage::Opening { round, .. } = stage {
            if field(&leaf, &["openedNow"]).as_arr().unwrap()[seat].is_null() {
                let link = link_at(&secret_of(key, 0), round).unwrap();
                calls.push((key, Call::Play(PlayCall::Open { table, round, link })));
            }
            continue;
        }
        let action = match (&stage, mine) {
            (Stage::Play, None)
                if sealed && t.summary().get("acting") == Some(&Json::Bool(true)) =>
            {
                seal
            }
            (Stage::Reveal { .. }, Some(s)) if field(s, &["actions"]).is_null() => reveal,
            _ => continue,
        };
        *seq += 1;
        calls.push((
            key,
            Call::Play(PlayCall::Act {
                table,
                seq: *seq,
                action: action.to_json().canonical(),
            }),
        ));
    }
    world.sim.sign(calls)
}

#[test]
fn dragon_tiger_is_played_with_sealed_plays_from_a_page() {
    let mut world = World::new(local());
    let mut players = vec![Player::new(&world, 0), Player::new(&world, 1)];
    let init = world.step(Vec::new(), true);
    for p in &mut players {
        let msg = block_message(&init, &p.subscription());
        p.page.block(&msg.canonical());
    }
    let bot_keys: Vec<ed25519::PrivateKey> =
        (2..8).map(|i| world.sim.local.player_key(i)).collect();
    // Everyone asks for Dragon Tiger.
    let mut pending: Vec<Tx> = Vec::new();
    let mut nonces = Vec::new();
    for p in &mut players {
        let nonce = world.sim.chain.kernel.accounts
            [&mine_kernel::AccountId(key_of(&p.key.public_key()))]
            .nonce;
        nonces.push(nonce);
        pending.push(tx_of(&p.page.enter_game(0, nonce, SKILL_DRAGON_TIGER.0)));
    }
    let calls = bot_keys
        .iter()
        .map(|k| {
            let Call::Enter {
                lobby,
                commit,
                pinned,
                ..
            } = world.sim.enter(k, 0, 0)
            else {
                unreachable!()
            };
            (
                k,
                Call::Enter {
                    lobby,
                    commit,
                    pinned,
                    game: Some(SKILL_DRAGON_TIGER),
                },
            )
        })
        .collect();
    pending.extend(world.sim.sign(calls));

    let mut seq = 0;
    let mut table = None;
    let mut reloaded = false;
    let mut withheld_round = None;
    let mut settled = false;
    for step in 0..4_000 {
        let mut txs = std::mem::take(&mut pending);
        if let Some(table) = table {
            txs.extend(bots(&mut world, &bot_keys, table, &mut seq));
        }
        let published = world.step(txs, true);
        if table.is_none() {
            table = world.sim.table_of(&players[0].key);
            if let Some(t) = table {
                for p in &mut players {
                    assert_eq!(
                        world.sim.table_of(&p.key),
                        Some(t),
                        "the pages sit at one table"
                    );
                    p.page.follow(&t.to_string()).unwrap();
                }
            }
        }
        for (index, p) in players.iter_mut().enumerate() {
            if p.starve {
                // A gateway leaves the table out of this block: the page holds the block final but
                // its leaf of the table is now one block old, in a sealed phase.
                let mut sub = p.subscription();
                sub.table = None;
                sub.proofs = false;
                sub.seat = None;
                let message = block_message(&published, &sub);
                Json::parse(&p.page.block(&message.canonical())).unwrap();
                let tried = p
                    .page
                    .act(&Json::obj([("type", Json::from("d8"))]).canonical());
                assert_eq!(
                    tried.as_ref().err().map(String::as_str),
                    Some("not taking actions now"),
                    "no move goes out, in the clear or sealed, on a stale leaf: {tried:?}"
                );
                p.starve = false;
                p.refused_stale = true;
                continue;
            }
            let message = block_message(&published, &p.subscription());
            let answer = Json::parse(&p.page.block(&message.canonical())).unwrap();
            for block in field(&answer, &["blocks"]).as_arr().unwrap_or(&[]) {
                if !field(block, &["seat"]).is_null() {
                    p.seat = field(block, &["seat"]).as_int().map(|s| s as usize);
                }
                for verdict in field(block, &["mine"]).as_arr().unwrap() {
                    if field(verdict, &["kind"]).as_str() == Some("reveal") {
                        assert_eq!(field(verdict, &["ok"]).as_bool(), Some(true), "{verdict:?}");
                        assert_eq!(field(verdict, &["proven"]).as_bool(), Some(true));
                        p.reveals_in += 1;
                    }
                    // A page that was just reloaded has no leaf before this block to prove it by.
                    if index == 0 && field(verdict, &["kind"]).as_str() == Some("act") {
                        assert_eq!(
                            field(verdict, &["proven"]).as_bool(),
                            Some(true),
                            "a seal is proven in like any action"
                        );
                    }
                }
                if let Some(s) = block.get("sealed").filter(|s| !s.is_null()) {
                    p.outcomes.push((
                        field(s, &["phase"]).as_int().unwrap(),
                        field(s, &["revealed"]).as_bool().unwrap(),
                    ));
                }
                let view = field(block, &["view"]);
                let round = field(view, &["phase", "round"]).as_int();
                for signed in field(block, &["submit"]).as_arr().unwrap() {
                    if field(signed, &["kind"]).as_str() == Some("reveal") {
                        p.reveals_sent += 1;
                        // Page 1 keeps its play to itself in round 3.
                        if index == 1 && round == Some(3) {
                            withheld_round = Some(3);
                            continue;
                        }
                    }
                    pending.push(tx_of(&signed.canonical()));
                }
                let sealed_phase = field(view, &["phase", "sealed"]).as_bool() == Some(true);
                let own = ["pick", "mine"]
                    .iter()
                    .any(|k| !field(view, &["table", k]).is_null());
                if sealed_phase && own && p.called == round {
                    p.saw_own_call = true;
                    // The page's own view shows its play sealed, and no gateway was told it.
                    let me = p.seat.unwrap();
                    assert_eq!(
                        field(view, &["table", "kit", "sealed"]).as_arr().unwrap()[me].as_bool(),
                        Some(true)
                    );
                }
                let open = field(view, &["legal"])
                    .as_arr()
                    .is_some_and(|l| !l.is_empty());
                if index == 0 && sealed_phase && open && round == Some(2) && !p.refused_stale {
                    p.starve = true;
                    continue;
                }
                if sealed_phase && open && round.is_some() && p.called != round {
                    p.called = round;
                    // Its lowest card: page 0 on Dragon, page 1 on Tiger.
                    let hand: Vec<i64> = field(view, &["table", "hand"])
                        .as_arr()
                        .unwrap()
                        .iter()
                        .filter_map(Json::as_int)
                        .collect();
                    let side = format!("{}{}", if index == 0 { 'd' } else { 't' }, hand[0]);
                    let signed = p
                        .page
                        .act(&Json::obj([("type", Json::from(side.as_str()))]).canonical())
                        .unwrap();
                    let json = Json::parse(&signed).unwrap();
                    assert!(
                        field(&json, &["sealed"]).as_int().is_some(),
                        "a call in a sealed phase is sent as a seal"
                    );
                    let tx = tx_of(&signed);
                    let Call::Play(PlayCall::Act { action, .. }) = &tx.call else {
                        panic!()
                    };
                    let sent = Json::parse(action).unwrap();
                    assert_eq!(
                        sent,
                        Json::obj([
                            ("hash", field(&sent, &["hash"]).clone()),
                            ("type", Json::from("seal")),
                        ]),
                        "the seal does not show the play: {action}"
                    );
                    pending.push(tx);
                    // Page 0 backs its play with a spark in round 4 once its play is in: its own
                    // view allows it, and the seal is sent again holding both.
                    let held = field(view, &["table", "kit", "held"]).as_arr().unwrap()
                        [p.seat.unwrap()]
                    .as_int()
                    .unwrap();
                    if index == 0 && round == Some(4) && held > 0 {
                        let signed = p
                            .page
                            .act(&Json::obj([("type", Json::from(side.as_str()))]).canonical())
                            .unwrap();
                        pending.push(tx_of(&signed));
                    }
                }
                if !field(block, &["settled"]).is_null() {
                    settled = true;
                }
            }
        }
        // Page 1 is reloaded in round 1, after it sealed: a new session from the same key takes
        // up its heat and what it kept, and reveals in time.
        if !reloaded && players[1].called == Some(1) {
            let kept = players[1].page.sealing();
            assert_ne!(kept, "null", "the page keeps what it sealed");
            let mut fresh = Player::new(&world, 1);
            fresh.page.resume(0, nonces[1]);
            fresh.page.follow(&table.unwrap().to_string()).unwrap();
            assert!(fresh.page.restore_sealing(&kept));
            fresh.seat = players[1].seat;
            fresh.called = players[1].called;
            fresh.reveals_in = players[1].reveals_in;
            fresh.outcomes = std::mem::take(&mut players[1].outcomes);
            players[1] = fresh;
            reloaded = true;
        }
        if settled && step > 0 {
            break;
        }
    }
    assert!(settled, "the heat settled");
    assert!(reloaded);
    assert_eq!(withheld_round, Some(3));
    let (a, b) = (&players[0], &players[1]);
    assert!(a.saw_own_call && b.saw_own_call);
    assert!(a.refused_stale, "the stale leaf was tried");
    // Page 0 revealed every round it sealed in (eight, and a tie round it played in); page 1
    // every round but the one it withheld.
    assert!(a.reveals_in >= 8, "{:?}", a.outcomes);
    assert_eq!(a.outcomes.iter().filter(|o| o.1).count(), a.reveals_in);
    assert!(a.outcomes.iter().all(|o| o.1), "{:?}", a.outcomes);
    assert!(b.reveals_in >= 7, "{:?}", b.outcomes);
    assert_eq!(b.outcomes.iter().filter(|o| o.1).count(), b.reveals_in);
    assert_eq!(
        b.outcomes.iter().filter(|o| !o.1).count(),
        1,
        "the withheld round is reported"
    );
}
