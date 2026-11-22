//! An adversarial review of what a page shows at a skill table (`docs/build/CHAIN-TABLES.md`):
//! each test here is an attack that worked on `lane/chain-tables` before its fix.
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{keccak256, Action, Json};
use mine_gateway::hub::{block_message, Subscription};
use mine_kernel::GameId;
use mine_node::sim::secret_of;
use mine_node::types::{key_of, Call, Tx};
use mine_table::games::{SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_ROULETTE};
use mine_table::{link_at, seal_and_reveal, PlayCall, Stage};
use mine_web::{
    harness::{key_hex, local, World},
    page::Page,
};

fn field<'a>(json: &'a Json, path: &[&str]) -> &'a Json {
    path.iter()
        .fold(json, |at, key| at.get(key).unwrap_or(&Json::Null))
}

/// Every other seat seals its smallest lantern on a spot by its seat, reveals it and opens its link.
fn others(
    world: &mut World,
    keys: &[ed25519::PrivateKey],
    play: GameId,
    table: u64,
    seq: &mut u64,
) -> Vec<Tx> {
    let Some(t) = world.sim.chain.tables.table(table) else {
        return Vec::new();
    };
    let leaf = Json::parse(&String::from_utf8(t.leaf()).unwrap()).unwrap();
    let state = field(&leaf, &["heat", "state"]).clone();
    let phase = field(&leaf, &["heat", "phaseIndex"]).as_int().unwrap() as usize;
    let seals = field(&leaf, &["seals"]).as_arr().unwrap().to_vec();
    let acting = t.summary().get("acting") == Some(&Json::Bool(true));
    let stage = t.stage.clone();
    let mut calls = Vec::new();
    for key in keys {
        let Some(seat) = t.seat_of(&mine_kernel::AccountId(key_of(&key.public_key()))) else {
            continue;
        };
        if let Stage::Opening { round, .. } = stage {
            if field(&leaf, &["openedNow"]).as_arr().unwrap()[seat].is_null() {
                let link = link_at(&secret_of(key, 0), round).unwrap();
                calls.push((key, Call::Play(PlayCall::Open { table, round, link })));
            }
            continue;
        }
        let tie = !field(&state, &["kit", "tie"]).is_null();
        let action = if play == SKILL_ROULETTE {
            let left: Vec<i64> = field(&state, &["left"]).as_arr().unwrap()[seat]
                .as_arr()
                .unwrap()
                .iter()
                .filter_map(Json::as_int)
                .collect();
            let worth = if tie {
                1
            } else {
                left.iter().min().copied().unwrap_or(1)
            };
            let spot = ["day", "night", "odd", "dozen-1", "dozen-3", "low"][seat % 6];
            Action::new(spot).with_int("worth", worth)
        } else if play == SKILL_DRAGON_TIGER {
            let played: Vec<i64> = field(&state, &["played"]).as_arr().unwrap()[seat]
                .as_arr()
                .unwrap()
                .iter()
                .filter_map(Json::as_int)
                .collect();
            let card = (1..=8).find(|c| tie || !played.contains(c)).unwrap_or(1);
            Action::new(&format!("{}{card}", if seat % 2 == 0 { 'd' } else { 't' }))
        } else {
            Action::new(["pass", "dont", "y6", "n4", "y8", "n10", "y5"][seat % 7])
        };
        let salt = keccak256(&[seat as u8, phase as u8]);
        let (seal, reveal) = seal_and_reveal(table, phase, seat, &salt, &[action]);
        let mine = seals
            .iter()
            .find(|s| field(s, &["seat"]).as_int() == Some(seat as i64));
        let send = match (&stage, mine) {
            (Stage::Play, None) if acting && !tie => seal,
            (Stage::Reveal { .. }, Some(s)) if field(s, &["actions"]).is_null() => reveal,
            _ => continue,
        };
        *seq += 1;
        calls.push((
            key,
            Call::Play(PlayCall::Act {
                table,
                seq: *seq,
                action: send.to_json().canonical(),
            }),
        ));
    }
    world.sim.sign(calls)
}

/// The pocket a phase event's wheel lands on, if it shows one.
fn landed(what: &Json) -> Option<i64> {
    field(what, &["cues"])
        .as_arr()?
        .iter()
        .find(|c| field(c, &["kind"]).as_str() == Some("draw"))
        .and_then(|c| field(c, &["amount"]).as_int())
}

/// A gateway that tells every other spin as landing one pocket on from where the chain's wheel
/// stopped. The table screen lands its wheel on the cue's pocket (`app/games/roulette/src/ui/
/// Board.tsx`), so a page that passed such an event on would show a result the chain never drew.
#[test]
fn a_gateway_cannot_show_a_spin_the_chain_did_not_draw() {
    let mut world = World::new(local());
    let key = world.sim.local.player_key(0);
    let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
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
    let others_keys: Vec<ed25519::PrivateKey> =
        (1..8).map(|i| world.sim.local.player_key(i)).collect();
    let nonce =
        world.sim.chain.kernel.accounts[&mine_kernel::AccountId(key_of(&key.public_key()))].nonce;
    let signed = Json::parse(&page.enter_game(0, nonce, SKILL_ROULETTE.0)).unwrap();
    let tx = Tx::decode(&mine_core::parse_hex(field(&signed, &["tx"]).as_str().unwrap()).unwrap())
        .unwrap();
    let mut pending = vec![tx];
    let calls = others_keys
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
                    game: Some(SKILL_ROULETTE),
                },
            )
        })
        .collect();
    pending.extend(world.sim.sign(calls));
    let (mut seq, mut table, mut seat) = (0, None, None);
    let (mut spins, mut honest_shown, mut forged_shown) = (0, 0, 0);
    let mut settled = false;
    for _ in 0..4_000 {
        let mut txs = std::mem::take(&mut pending);
        if let Some(t) = table {
            txs.extend(others(
                &mut world,
                &others_keys,
                SKILL_ROULETTE,
                t,
                &mut seq,
            ));
        }
        let published = world.step(txs, true);
        if table.is_none() {
            table = world.sim.table_of(&key);
            if let Some(t) = table {
                page.follow(&t.to_string()).unwrap();
            }
        }
        let sub = Subscription {
            on: true,
            table: page.0.table(),
            seat,
            full: true,
            proofs: page.0.table().is_some(),
            presence: false,
            watch: page.0.watch(),
        };
        let mut message = block_message(&published, &sub);
        // The gateway's lie: every other spin lands one pocket on.
        let mut told: Vec<(i64, bool)> = Vec::new();
        if let Json::Obj(fields) = &mut message {
            if let Some(Json::Arr(events)) = fields.get_mut("events") {
                for event in events.iter_mut() {
                    let Json::Arr(pair) = event else { continue };
                    let Some(Json::Obj(what)) = pair.get_mut(1) else {
                        continue;
                    };
                    let Some(Json::Obj(heat)) = what.get_mut("what") else {
                        continue;
                    };
                    let Some(Json::Arr(cues)) = heat.get_mut("cues") else {
                        continue;
                    };
                    let Some(pocket) = cues.iter().find_map(|c| {
                        (field(c, &["kind"]).as_str() == Some("draw"))
                            .then(|| field(c, &["amount"]).as_int())
                            .flatten()
                    }) else {
                        continue;
                    };
                    spins += 1;
                    let forge = spins % 2 == 0;
                    let shown = if forge { pocket % 36 + 1 } else { pocket };
                    for cue in cues.iter_mut() {
                        let kind = field(cue, &["kind"]).as_str().unwrap_or("").to_string();
                        if let (Json::Obj(c), "spin" | "draw") = (cue, kind.as_str()) {
                            c.insert("amount".into(), Json::Int(shown));
                        }
                    }
                    told.push((shown, forge));
                }
            }
        }
        let answer = Json::parse(&page.block(&message.canonical())).unwrap();
        for block in field(&answer, &["blocks"]).as_arr().unwrap_or(&[]) {
            if !field(block, &["seat"]).is_null() {
                seat = field(block, &["seat"]).as_int().map(|s| s as usize);
            }
            for event in field(block, &["events"]).as_arr().unwrap_or(&[]) {
                let what = event.as_arr().and_then(|e| e.get(1)).unwrap_or(&Json::Null);
                let Some(shown) = landed(field(what, &["what"])) else {
                    continue;
                };
                match told.iter().find(|(p, _)| *p == shown) {
                    Some((_, true)) => forged_shown += 1,
                    Some((_, false)) => honest_shown += 1,
                    None => {}
                }
            }
            settled |= !field(block, &["settled"]).is_null();
        }
        if settled {
            break;
        }
    }
    assert!(settled, "the heat settled");
    assert!(spins >= 8, "{spins} spins were told");
    assert!(
        honest_shown >= 4,
        "the chain's own spins are shown: {honest_shown}"
    );
    assert_eq!(
        forged_shown, 0,
        "a spin the chain never drew is never shown"
    );
}

/// The other side of the check: a gateway that tells the truth has every turned card and every
/// roll passed on, at Dragon Tiger and Craps, and no fault is raised.
#[test]
fn every_turn_and_roll_the_chain_drew_is_shown() {
    for (play, kind) in [(SKILL_DRAGON_TIGER, "turn"), (SKILL_CRAPS, "die")] {
        let mut world = World::new(local());
        let key = world.sim.local.player_key(0);
        let mut page = Page::new(&world.anchor(), &key_hex(&key)).unwrap();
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
        let keys: Vec<ed25519::PrivateKey> =
            (1..8).map(|i| world.sim.local.player_key(i)).collect();
        let nonce = world.sim.chain.kernel.accounts
            [&mine_kernel::AccountId(key_of(&key.public_key()))]
            .nonce;
        let signed = Json::parse(&page.enter_game(0, nonce, play.0)).unwrap();
        let hex = field(&signed, &["tx"]).as_str().unwrap();
        let mut pending = vec![Tx::decode(&mine_core::parse_hex(hex).unwrap()).unwrap()];
        let calls = keys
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
                let game = Some(play);
                (
                    k,
                    Call::Enter {
                        lobby,
                        commit,
                        pinned,
                        game,
                    },
                )
            })
            .collect();
        pending.extend(world.sim.sign(calls));
        let (mut seq, mut table, mut seat) = (0, None, None);
        let (mut told, mut shown, mut settled) = (0, 0, false);
        for _ in 0..4_000 {
            let mut txs = std::mem::take(&mut pending);
            if let Some(t) = table {
                txs.extend(others(&mut world, &keys, play, t, &mut seq));
            }
            let published = world.step(txs, true);
            if table.is_none() {
                table = world.sim.table_of(&key);
                if let Some(t) = table {
                    page.follow(&t.to_string()).unwrap();
                }
            }
            let sub = Subscription {
                on: true,
                table: page.0.table(),
                seat,
                full: true,
                proofs: page.0.table().is_some(),
                presence: false,
                watch: page.0.watch(),
            };
            let message = block_message(&published, &sub);
            let has = |events: &Json| {
                events
                    .as_arr()
                    .unwrap_or(&[])
                    .iter()
                    .filter(|e| {
                        let what = e.as_arr().and_then(|e| e.get(1)).unwrap_or(&Json::Null);
                        field(what, &["what", "cues"])
                            .as_arr()
                            .unwrap_or(&[])
                            .iter()
                            .any(|c| field(c, &["kind"]).as_str() == Some(kind))
                    })
                    .count()
            };
            if page.0.table().is_some() {
                told += has(field(&message, &["events"]));
            }
            let answer = Json::parse(&page.block(&message.canonical())).unwrap();
            for block in field(&answer, &["blocks"]).as_arr().unwrap_or(&[]) {
                if !field(block, &["seat"]).is_null() {
                    seat = field(block, &["seat"]).as_int().map(|s| s as usize);
                }
                shown += has(field(block, &["events"]));
                let faults = format!("{:?}", field(block, &["faults"]));
                assert!(!faults.contains("luck"), "{play:?}: {faults}");
                settled |= !field(block, &["settled"]).is_null();
            }
            if settled {
                break;
            }
        }
        assert!(settled, "{play:?} settled");
        assert!(told >= 8, "{play:?}: {told} told");
        assert_eq!(shown, told, "{play:?}: every one the chain drew is shown");
    }
}
