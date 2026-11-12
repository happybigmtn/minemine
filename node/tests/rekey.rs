//! The move from Home to Spread, with its rekey, run in one process with no consensus: the
//! vote, the ceremony among the seven, the logs finalized in blocks, the handoff signed by the
//! old key and by the new set, the takeover, and a heat that is in play across it.
use commonware_codec::Encode;
use commonware_cryptography::{bls12381::primitives::group::Share, ed25519, Signer as _};
use mine_kernel::invariants;
use mine_node::{
    ceremony::{HandoffBook, Party, Wire},
    dkg,
    exec::Note,
    local::Local,
    sim::Sim,
    types::{key_of, Call, Key},
};
use mine_registry::{
    registry::{Event as RegEvent, Kind},
    KeyChain, Motion, Stage,
};
use std::collections::BTreeMap;

fn local() -> Local {
    Local {
        validators: 7,
        players: 16,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 12,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    }
}

struct World {
    sim: Sim,
    keys: Vec<ed25519::PrivateKey>,
    shares: BTreeMap<Key, Share>,
}

fn world() -> World {
    let local = local();
    let keys: Vec<_> = (0..7).map(|i| local.validator_key(i)).collect();
    let shares = local
        .deal()
        .1
        .into_iter()
        .map(|(k, s)| (key_of(&k), s))
        .collect();
    let mut sim = Sim::new(local);
    sim.check_root = true;
    World { sim, keys, shares }
}

fn registry_events(notes: &[Note]) -> Vec<RegEvent> {
    notes
        .iter()
        .filter_map(|n| match n {
            Note::Registry(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// A quorum of the seated set votes to advance to Spread; the ceremony opens in the same block.
fn vote(w: &mut World) -> u64 {
    let motion = Motion::Advance { to: Stage::Spread };
    // Five of seven is the quorum; the motion passes on the fifth vote.
    let calls = w.keys[..5]
        .iter()
        .map(|k| (k, Call::Vote(motion)))
        .collect();
    let txs = w.sim.sign(calls);
    let outcome = w.sim.block(200, txs);
    assert!(
        outcome.receipts.iter().all(|r| r.ok),
        "{:?}",
        outcome.receipts
    );
    assert!(registry_events(&outcome.notes).contains(&RegEvent::MotionPassed { motion }));
    let opened = outcome.notes.iter().find_map(|n| match n {
        Note::CeremonyOpened { round, .. } => Some(*round),
        _ => None,
    });
    opened.expect("the vote makes a rekey due, and the chain opens it")
}

/// Every validator joins the open round and the dealings and acknowledgements are exchanged,
/// except those to and from `absent`.
fn deal(w: &World, absent: &[usize]) -> Vec<Party> {
    let c = w.sim.chain.ceremony.clone().expect("a ceremony is open");
    assert_eq!(c.kind, Kind::Rekey);
    let info = w.sim.chain.ceremony_info().unwrap();
    let chain_id = w.sim.chain.config.chain_id;
    let mut parties: Vec<Party> = w
        .keys
        .iter()
        .map(|k| {
            Party::join(
                &chain_id,
                c.round,
                info.clone(),
                k,
                None,
                &c.dealers,
                &c.players,
            )
        })
        .collect();
    let ids: Vec<Key> = w.keys.iter().map(|k| key_of(&k.public_key())).collect();
    for from in 0..parties.len() {
        if absent.contains(&from) {
            continue;
        }
        let dealings: Vec<(Key, Wire)> = parties[from].dealings().to_vec();
        assert_eq!(dealings.len(), 7);
        for (to, wire) in dealings {
            let to_index = ids.iter().position(|id| *id == to).unwrap();
            if absent.contains(&to_index) {
                continue;
            }
            let ack = parties[to_index]
                .receive(&ids[from], &wire)
                .expect("a dealing is acknowledged");
            assert!(parties[from].receive(&to, &ack).is_none());
        }
    }
    parties
}

fn logs_tx(
    w: &World,
    parties: &mut [Party],
    round: u64,
    absent: &[usize],
) -> Vec<mine_node::types::Tx> {
    let mut calls = Vec::new();
    for (i, party) in parties.iter_mut().enumerate() {
        if absent.contains(&i) {
            continue;
        }
        calls.push((
            &w.keys[i],
            Call::DealerLog {
                round,
                log: party.log().expect("a dealer has a log"),
            },
        ));
    }
    w.sim.sign(calls)
}

#[test]
fn the_seven_rekey_into_spread_and_a_client_follows_the_handoff_from_genesis() {
    let mut w = world();
    let genesis_key = w.sim.chain.registry.term().key.clone();
    let genesis_set = w.sim.chain.registry.term().set.clone();
    let chain_id = w.sim.chain.config.chain_id;
    assert_eq!(w.sim.chain.registry.stage, Stage::Home);
    w.sim.block(200, Vec::new());

    // No ceremony runs without a cause (GDD 10.4: "No routine reshare, at any stage").
    for _ in 0..50 {
        let outcome = w.sim.block(200, Vec::new());
        assert!(!outcome
            .notes
            .iter()
            .any(|n| matches!(n, Note::CeremonyOpened { .. })));
    }
    assert!(w.sim.chain.ceremony.is_none());

    let round = vote(&mut w);
    let mut parties = deal(&w, &[]);
    assert!(parties.iter().all(Party::all_acked));

    // The logs go into a block; with every dealer's log in, the ceremony concludes there.
    let txs = logs_tx(&w, &mut parties, round, &[]);
    let outcome = w.sim.block(200, txs);
    assert!(
        outcome.receipts.iter().all(|r| r.ok),
        "{:?}",
        outcome.receipts
    );
    assert!(outcome.notes.contains(&Note::CeremonyClosed {
        round,
        ok: true,
        logs: 7
    }));
    let concluded = w.sim.chain.head.height;
    let began = registry_events(&outcome.notes);
    assert!(began.contains(&RegEvent::StageBegan {
        stage: Stage::Spread
    }));
    let takeover = w.sim.chain.takeover().expect("a term waits to begin");
    assert_eq!(takeover, concluded + 12);
    assert!(began.contains(&RegEvent::TermBegan {
        number: 1,
        start_height: takeover + 1,
        kind: Kind::Rekey
    }));

    // Every player computes its share from the finalized logs, and all see one public key,
    // which is not the old one and is the one the chain recorded.
    let logs: BTreeMap<Key, Vec<u8>> = w
        .sim
        .last
        .as_ref()
        .unwrap()
        .txs
        .iter()
        .filter_map(|tx| match &tx.call {
            Call::DealerLog { log, .. } => Some((tx.signer, log.clone())),
            _ => None,
        })
        .collect();
    let finished: Vec<_> = parties
        .into_iter()
        .map(|p| p.finish(&logs).expect("a player gets its share"))
        .collect();
    let new_key = dkg::group_key(finished[0].0.public());
    assert!(finished
        .iter()
        .all(|(o, _)| dkg::group_key(o.public()) == new_key));
    assert_ne!(new_key, genesis_key, "a rekey makes a new key");
    assert_eq!(w.sim.chain.registry.term().key, new_key);
    assert_eq!(
        w.sim.chain.sharing(1).unwrap().encode(),
        finished[0].0.public().encode()
    );
    assert!(
        finished[0].0.revealed().is_empty(),
        "no share was published"
    );

    // The handoff: the old term's shares sign it, and so does the new set.
    let latest = w.sim.chain.registry.term().clone();
    let old = w.sim.chain.sharing(0).unwrap();
    let mut book = HandoffBook::new(
        chain_id,
        1,
        takeover,
        latest.key.clone(),
        latest.set.clone(),
        old,
    );
    assert!(book.assemble(0, &genesis_key).is_none());
    for (i, key) in w.keys.iter().enumerate() {
        let id = key_of(&key.public_key());
        let wire = book.sign(key, w.shares.get(&id));
        book.receive(&id, &wire);
        // Four partial signatures are not the old key's signature: its threshold is five.
        assert_eq!(book.assemble(0, &genesis_key).is_some(), i >= 4);
    }
    let handoff = book.assemble(0, &genesis_key).unwrap();

    // A heat starts now and will still be in play when the key changes.
    let players: Vec<_> = (0..8).map(|i| w.sim.local.player_key(i)).collect();
    let calls = players.iter().map(|k| (k, w.sim.enter(k, 0, 0))).collect();
    let txs = w.sim.sign(calls);
    w.sim.block(200, txs);
    w.sim.block(200, Vec::new());
    let table = w.sim.table_of(&players[0]).expect("the eight were seated");

    // The block that ends the term is not valid until the handoff is stored.
    while w.sim.chain.head.height < takeover - 1 {
        w.sim.block(200, Vec::new());
    }
    let refused = w
        .sim
        .build(200, 1, Vec::new())
        .err()
        .expect("no handoff, no last block");
    assert!(refused.contains("handoff"), "{refused}");
    let txs = w
        .sim
        .sign(vec![(&w.keys[2], Call::Handoff(handoff.encode()))]);
    let outcome = w.sim.block(200, txs);
    assert!(outcome.receipts[0].ok, "{:?}", outcome.receipts);
    assert_eq!(w.sim.chain.head.height, takeover);
    assert_eq!(w.sim.chain.head.term, 0);

    // The next block is the new term's first: its views start again.
    w.sim.block(200, Vec::new());
    let first = w.sim.last.clone().unwrap();
    assert_eq!((first.term, first.view, first.parent_view), (1, 1, 0));
    assert_eq!(
        first.seeds.len(),
        1,
        "it carries the seed of the old term's last view"
    );
    assert_eq!(w.sim.chain.takeover(), None);
    assert_eq!(w.sim.chain.registry.stage, Stage::Spread);
    // The old term's output is still held, for whoever must check the last old seeds.
    assert!(w.sim.chain.sharing(0).is_some() && w.sim.chain.sharing(1).is_some());

    // The heat plays on across the change and settles through the kernel.
    assert!(
        w.sim.chain.tables.table(table).is_some(),
        "the heat is still in play"
    );
    let seats: Vec<_> = players.iter().map(|k| (k, 0)).collect();
    w.sim.play_out(table, &seats);
    assert_eq!(w.sim.chain.tables.stats.settled, 1);
    invariants::check_state(&w.sim.chain.kernel).expect("the kernel's invariants hold");

    // A client that holds only the first block's key reaches the new key by the handoff the
    // chain stored, and by no other.
    let stored = w
        .sim
        .chain
        .registry
        .term()
        .handoff
        .clone()
        .expect("the handoff is in the registry");
    let mut client = KeyChain::new(chain_id, genesis_key.clone(), genesis_set);
    client
        .accept(&stored)
        .expect("the handoff checks from genesis");
    assert_eq!(client.key(), &new_key[..]);
    assert_eq!(client.key_at(takeover).unwrap().1, &genesis_key[..]);
    assert_eq!(client.key_at(takeover + 1).unwrap().1, &new_key[..]);
    let mut forged = stored.clone();
    forged.takeover_height += 1;
    let mut other = KeyChain::new(
        chain_id,
        genesis_key,
        w.sim.chain.registry.terms[0].set.clone(),
    );
    assert!(other.accept(&forged).is_err());

    // No second ceremony follows: the cause is spent.
    for _ in 0..40 {
        let outcome = w.sim.block(200, Vec::new());
        assert!(!outcome
            .notes
            .iter()
            .any(|n| matches!(n, Note::CeremonyOpened { .. })));
    }
}

#[test]
fn a_ceremony_in_which_a_share_is_published_does_not_count_and_is_run_again() {
    // GDD 10.4: "Below the Minority stage a ceremony counts only if no share at all was
    // published in it."
    let mut w = world();
    w.sim.block(200, Vec::new());
    let round = vote(&mut w);
    // Validator 6 is offline for the dealing: it acknowledges nothing and deals nothing, so the
    // six dealers that finish publish its dealings in their logs.
    let mut parties = deal(&w, &[6]);
    let txs = logs_tx(&w, &mut parties, round, &[6]);
    let outcome = w.sim.block(200, txs);
    assert!(
        outcome.receipts.iter().all(|r| r.ok),
        "{:?}",
        outcome.receipts
    );
    // Six logs are not seven, so the ceremony waits for its deadline.
    assert!(w.sim.chain.ceremony.is_some());
    let mut closed = None;
    let mut reopened = None;
    for _ in 0..40 {
        let outcome = w.sim.block(200, Vec::new());
        for note in &outcome.notes {
            match note {
                Note::CeremonyClosed { round, ok, logs } => closed = Some((*round, *ok, *logs)),
                Note::CeremonyOpened { round, .. } => reopened = Some(*round),
                _ => {}
            }
        }
        let events = registry_events(&outcome.notes);
        if closed.is_some() && reopened.is_none() {
            assert!(
                events.contains(&RegEvent::CeremonyVoid { round }),
                "{events:?}"
            );
        }
    }
    assert_eq!(closed, Some((round, true, 6)), "the logs give a key");
    // The key is not used: the term and the stage are as they were, and a new round is open.
    assert_eq!(w.sim.chain.registry.stage, Stage::Home);
    assert_eq!(w.sim.chain.registry.terms.len(), 1);
    assert_eq!(reopened, Some(round + 1));
}

#[test]
fn a_dealer_that_signs_two_logs_for_one_round_is_removed_by_rule() {
    // Validators 6.1: removal is by rule. The registry's test of the rule is its own; this one
    // holds that the node feeds it.
    let mut w = world();
    w.sim.block(200, Vec::new());
    let round = vote(&mut w);
    let mut honest = deal(&w, &[]);
    // The same dealer runs the round a second time with nobody answering, and signs that too.
    let mut second = deal(&w, &[0, 1, 2, 3, 4, 5, 6]);
    let first_log = honest[3].log().unwrap();
    let second_log = second[3].log().unwrap();
    assert_ne!(first_log, second_log);
    let txs = w.sim.sign(vec![
        (
            &w.keys[3],
            Call::DealerLog {
                round,
                log: first_log.clone(),
            },
        ),
        (
            &w.keys[3],
            Call::DealerLog {
                round,
                log: first_log,
            },
        ),
        (
            &w.keys[3],
            Call::DealerLog {
                round,
                log: second_log,
            },
        ),
        (
            &w.keys[1],
            Call::DealerLog {
                round,
                log: vec![1, 2, 3],
            },
        ),
        (
            &w.keys[1],
            Call::DealerLog {
                round: round + 9,
                log: Vec::new(),
            },
        ),
        (
            &w.sim.local.player_key(0),
            Call::DealerLog {
                round,
                log: Vec::new(),
            },
        ),
    ]);
    let outcome = w.sim.block(200, txs);
    let whys: Vec<&str> = outcome.receipts.iter().map(|r| r.why.as_str()).collect();
    assert_eq!(
        whys,
        [
            "",
            "node/log-already-in",
            "node/log-already-in",
            "node/bad-dealer-log",
            "node/no-ceremony",
            "node/not-a-dealer"
        ]
    );
    let id = key_of(&w.keys[3].public_key());
    assert!(registry_events(&outcome.notes)
        .iter()
        .any(|e| matches!(e, RegEvent::Removed { operator, .. } if *operator == id)));
}
