//! Tests of the gateway and the light client. The chain under them is driven in one process
//! (`mine_node::sim`), and its blocks are certified here with the first term's real shares, so
//! every certificate a client checks is a real threshold certificate.
use commonware_codec::Encode;
use commonware_consensus::{
    simplex::types::{Finalization, Finalize, Proposal},
    types::{Epoch, Round, View},
};
use commonware_cryptography::{ed25519, Signer as _};
use commonware_parallel::Sequential;
use commonware_utils::{channel::mpsc, non_empty};
use mine_core::{hex, parse_hex, Json};
use mine_gateway::{
    agent::{proven_leaf, receipt, summarize, Agent, Conn, NotProven, OpenGate},
    hub::{description, Hub, Quotas, Subscription, QUOTA_WINDOW},
    light::{Light, LightError, Seen},
};
use mine_kernel::{Asset, TxBody, MINE};
use mine_node::{
    app::{Mailbox, Msg, Published, Sink},
    exec::{account_key, Outcome},
    kcodec,
    local::Local,
    sim::Sim,
    types::{key_of, Block, Call, Digest, Scheme, Tx},
};
use std::{
    collections::BTreeSet,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{atomic::Ordering, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

fn local(validators: usize) -> Local {
    Local {
        validators,
        players: 24,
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
}

/// The first term's validators as signers.
fn signers(local: &Local) -> Vec<Scheme> {
    let (output, shares) = local.deal();
    let ns = mine_node::types::consensus_namespace_for(&local.genesis().chain_id());
    shares
        .into_iter()
        .map(|(_, share)| {
            Scheme::signer(
                &ns,
                local.validator_set(),
                output.public().clone(),
                share,
            )
            .unwrap()
        })
        .collect()
}

/// A finality certificate for a block, signed by the first `n` of `signers`.
fn certify(signers: &[Scheme], n: usize, block: &Block) -> Vec<u8> {
    let round = Round::new(Epoch::new(block.term), View::new(block.view));
    let proposal = Proposal::new(round, View::new(block.parent_view), block.digest());
    let votes: Vec<Finalize<Scheme, Digest>> = signers[..n]
        .iter()
        .map(|s| Finalize::sign(s, proposal.clone()).unwrap())
        .collect();
    Finalization::from_finalizes(&signers[0], non_empty![@&votes], &Sequential)
        .expect("a quorum certifies")
        .encode()
        .to_vec()
}

struct World {
    sim: Sim,
    signers: Vec<Scheme>,
    light: Light,
}

fn world() -> World {
    let local = local(4);
    let light = Light::new(&local.genesis()).unwrap();
    World {
        signers: signers(&local),
        sim: Sim::new(local),
        light,
    }
}

fn subscription() -> Mutex<Subscription> {
    Mutex::new(Subscription::default())
}

#[test]
fn a_block_is_final_for_a_client_only_by_a_certificate_of_its_terms_key() {
    let mut w = world();
    w.sim.block(200, Vec::new());
    let block = w.sim.last.clone().unwrap();
    let certificate = certify(&w.signers, 3, &block);
    // Three of four is the quorum.
    assert_eq!(
        w.light.block(&block.encode(), Some(&certificate)),
        Ok(Seen::Final(vec![block.height]))
    );
    assert_eq!(w.light.root_at(block.height), Some(block.state_root));

    w.sim.block(200, Vec::new());
    let next = w.sim.last.clone().unwrap();
    // The last block's certificate does not make this one final.
    assert_eq!(
        w.light.block(&next.encode(), Some(&certificate)),
        Err(LightError::CertificateForAnother)
    );
    // A block changed after it was certified is another block.
    let mut changed = next.clone();
    changed.state_root[0] ^= 1;
    assert_eq!(
        w.light
            .block(&changed.encode(), Some(&certify(&w.signers, 3, &next))),
        Err(LightError::CertificateForAnother)
    );
    // A certificate made with another key is not the term's, however many signed it.
    let mut other = local(4);
    other.base_port = 1;
    let strangers: Vec<Scheme> = {
        use commonware_cryptography::bls12381::{
            dkg::feldman_desmedt::deal,
            primitives::{sharing::Mode, variant::MinSig},
        };
        use commonware_utils::N3f1;
        use rand::{rngs::StdRng, SeedableRng};
        let (output, shares) = deal::<MinSig, _, N3f1>(
            StdRng::seed_from_u64(99),
            Mode::NonZeroCounter,
            other.validator_set(),
        )
        .unwrap();
        let ns = mine_node::types::consensus_namespace_for(&other.genesis().chain_id());
        shares
            .iter_pairs()
            .map(|(_, s)| {
                Scheme::signer(
                    &ns,
                    other.validator_set(),
                    output.public().clone(),
                    s.clone(),
                )
                .unwrap()
            })
            .collect()
    };
    assert_eq!(
        w.light
            .block(&next.encode(), Some(&certify(&strangers, 4, &next))),
        Err(LightError::BadCertificate)
    );
    assert_eq!(
        w.light.block(b"not a block", None),
        Err(LightError::NotABlock)
    );
    assert_eq!(
        w.light.block(&next.encode(), Some(b"junk")),
        Err(LightError::NotACertificate)
    );
    assert_eq!(w.light.root_at(next.height), None);

    // A block that comes with no certificate is held, and is final once a descendant is.
    assert_eq!(w.light.block(&next.encode(), None), Ok(Seen::Held));
    w.sim.block(200, Vec::new());
    let tip = w.sim.last.clone().unwrap();
    assert_eq!(
        w.light
            .block(&tip.encode(), Some(&certify(&w.signers, 4, &tip))),
        Ok(Seen::Final(vec![next.height, tip.height]))
    );
    assert_eq!(w.light.certificates, 2);
    // A block that claims a term its height does not belong to is refused before any key is tried.
    let mut claimed = tip.clone();
    claimed.term = 1;
    assert!(matches!(
        w.light
            .block(&claimed.encode(), Some(&certify(&w.signers, 4, &claimed))),
        Err(LightError::WrongTerm)
    ));
}

#[test]
fn a_read_comes_with_a_proof_the_client_checks_against_a_certified_root() {
    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let payer = w.sim.local.player_key(0);
    let payee = w.sim.local.player_key(1);
    let pay = Call::Kernel(TxBody::Transfer {
        to: mine_kernel::AccountId(key_of(&payee.public_key())),
        asset: Asset::Mine,
        amount: 5 * MINE,
        tag: 0,
    });
    let txs = w.sim.sign(vec![(&payer, pay)]);
    let outcome = w.sim.block(200, txs);
    let block = w.sim.last.clone().unwrap();
    let certificate = certify(&w.signers, 3, &block);
    hub.publish(Published {
        block: Arc::new(block.clone()),
        digest: block.digest(),
        certificate: Some(certificate.clone()),
        chain: Arc::new(w.sim.chain.clone()),
        outcome: Arc::new(outcome),
    });

    let mut quotas = Quotas::new(Instant::now());
    let ask = |request: Json, quotas: &mut Quotas| {
        hub.answer(&request, &subscription(), quotas, Instant::now())
            .unwrap()
    };
    let address = hex(&key_of(&payee.public_key()));
    let reply = ask(
        Json::obj([
            ("t", Json::from("balance")),
            ("address", Json::from(address.as_str())),
        ]),
        &mut quotas,
    );
    let height = reply.get("height").unwrap().as_int().unwrap() as u64;
    let key = parse_hex(reply.get("key").unwrap().as_str().unwrap()).unwrap();
    let leaf = parse_hex(reply.get("leaf").unwrap().as_str().unwrap()).unwrap();
    let proof = parse_hex(reply.get("proof").unwrap().as_str().unwrap()).unwrap();
    assert_eq!(key, account_key(&key_of(&payee.public_key())));
    // Before the client has verified the block, the proof proves nothing to it.
    assert_eq!(
        w.light.read(height, &key, Some(&leaf), &proof),
        Err(LightError::NoRootAt(height))
    );
    w.light.block(&block.encode(), Some(&certificate)).unwrap();
    w.light
        .read(height, &key, Some(&leaf), &proof)
        .expect("the read is proven");
    // What the client trusts is the leaf it checked, not the figure the gateway spelled out.
    let (_, mine, ..) = kcodec::read_account_head(&leaf).unwrap();
    assert_eq!(
        mine,
        w.sim.chain.kernel.accounts[&mine_kernel::AccountId(key_of(&payee.public_key()))].mine
    );
    assert_eq!(
        reply.get("mine").unwrap().as_str().unwrap(),
        mine.to_string()
    );
    let mut richer = leaf.clone();
    richer[9] ^= 0x40;
    assert_eq!(
        w.light.read(height, &key, Some(&richer), &proof),
        Err(LightError::BadProof)
    );
    assert_eq!(
        w.light.read(height, &key, None, &proof),
        Err(LightError::BadProof)
    );
    // A key that holds nothing is proven to hold nothing.
    let reply = ask(
        Json::obj([("t", Json::from("read")), ("key", Json::from("0x6b61ff"))]),
        &mut quotas,
    );
    assert!(reply.get("leaf").unwrap().is_null());
    let proof = parse_hex(reply.get("proof").unwrap().as_str().unwrap()).unwrap();
    w.light
        .read(height, &[0x6b, 0x61, 0xff], None, &proof)
        .expect("the absence is proven");
}

#[test]
fn the_chain_describes_itself_and_the_client_checks_the_hashes() {
    let w = world();
    let about = description(&w.sim.chain);
    let rules = w
        .light
        .description(&about)
        .expect("the description is of this chain's rules");
    // An agent reads what it needs from it: the tiers, the rake, the opening window, the games.
    assert_eq!(
        rules
            .get("params")
            .unwrap()
            .get("frozen")
            .unwrap()
            .get("rakeBps")
            .unwrap()
            .as_int(),
        Some(200)
    );
    assert_eq!(
        rules
            .get("tables")
            .unwrap()
            .get("windowMs")
            .unwrap()
            .as_int(),
        Some(750)
    );
    let game = &rules.get("games").unwrap().as_arr().unwrap()[0];
    assert_eq!(game.get("name").unwrap().as_str(), Some("skill-roulette"));
    assert_eq!(game.get("crateHash").unwrap().as_str().unwrap().len(), 64);
    assert_eq!(
        about.get("stage").unwrap().get("name").unwrap().as_str(),
        Some("home")
    );
    assert!(
        about
            .get("schema")
            .unwrap()
            .get("calls")
            .unwrap()
            .as_arr()
            .unwrap()
            .len()
            >= 11
    );
    assert!(about
        .get("refusals")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .any(|r| r.get("code").unwrap().as_str() == Some("gateway/quota")));
    // A gateway that shows other rules, even one number, is caught.
    let text = about.canonical();
    let softened = Json::parse(&text.replacen("\"windowMs\":750", "\"windowMs\":7500", 1)).unwrap();
    assert_eq!(
        w.light.description(&softened).err(),
        Some(LightError::OtherRules)
    );
    let frozen =
        Json::parse(&text.replacen("\"rakeBurnBps\":0", "\"rakeBurnBps\":100", 1)).unwrap();
    assert_eq!(
        w.light.description(&frozen).err(),
        Some(LightError::OtherRules)
    );
    // Another network's description is another chain's.
    let mut elsewhere = local(4);
    elsewhere.tick_ms = 30_000;
    assert_eq!(
        w.light.description(&description(&elsewhere.chain())).err(),
        Some(LightError::OtherRules)
    );
}

#[test]
fn what_an_account_and_a_connection_may_ask_is_a_rule() {
    let mut w = world();
    // A third account authorises a session key before the gateway reads the state.
    let c = w.sim.local.player_key(2);
    let session = ed25519::PrivateKey::from_seed(77_002);
    let height = w.sim.chain.head.height;
    let grant = Call::Kernel(TxBody::Authorise {
        by: mine_kernel::Authority::AccountKey,
        grant: mine_kernel::KeyGrant {
            key: mine_kernel::AccountId(key_of(&session.public_key())),
            scope: mine_kernel::keys::EVERY_SCOPE,
            limit: MINE,
            tips: 0,
            expires: height + 1_000,
        },
    });
    let txs = w.sim.sign(vec![(&c, grant)]);
    assert!(w.sim.block(200, txs).receipts.iter().all(|r| r.ok));
    let hub = Hub::new(w.sim.chain.clone());
    let limit = w.sim.chain.config.node.submits_per_ten_seconds;
    let a = w.sim.local.player_key(0);
    let b = w.sim.local.player_key(1);
    let chain_id = w.sim.chain.config.chain_id;
    let until = w
        .sim
        .chain
        .head
        .height
        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
    let tx = |key, n: u64| {
        Tx::sign_until(
            &chain_id,
            key,
            n,
            until,
            Call::Kernel(TxBody::CancelWaiting),
        )
        .encode()
    };
    let now = Instant::now();
    for n in 0..limit as u64 {
        assert!(hub.accept(tx(&a, n), now).is_ok());
    }
    assert_eq!(hub.accept(tx(&a, 999), now), Err("gateway/quota"));
    // The allowance is the account's: another account is not throttled by it.
    assert!(hub.accept(tx(&b, 0), now).is_ok());
    // And it is steady: the next window gives it again.
    assert!(hub.accept(tx(&a, 1_000), now + QUOTA_WINDOW).is_ok());
    // A session key nobody authorised may name any account. It is turned away before anything
    // is counted, so it cannot use up the account's allowance: `b` has all of its own left.
    let stranger = ed25519::PrivateKey::from_seed(77_001);
    let named = key_of(&b.public_key());
    let forged = |n: u64| {
        Tx::sign_for_until(
            &chain_id,
            named,
            &stranger,
            n,
            until,
            Call::Kernel(TxBody::CancelWaiting),
        )
    };
    for n in 0..2 * limit as u64 {
        assert!(forged(n).verify(&chain_id, &mine_node::wallet::WalletRules::settled()));
        assert_eq!(
            hub.accept(forged(n).encode(), now),
            Err("gateway/not-a-session-key")
        );
    }
    for n in 1..limit as u64 {
        assert!(hub.accept(tx(&b, n), now).is_ok());
    }
    assert_eq!(hub.accept(tx(&b, 999), now), Err("gateway/quota"));
    // A session key the account did authorise is counted by itself: when it has used its
    // allowance up, the account's own key still has all of its own, so the account can
    // always reach the chain to revoke it.
    let named = key_of(&c.public_key());
    let by_session = |n: u64| {
        Tx::sign_for_until(
            &chain_id,
            named,
            &session,
            n,
            until,
            Call::Kernel(TxBody::CancelWaiting),
        )
    };
    for n in 0..limit as u64 {
        assert!(hub.accept(by_session(n).encode(), now).is_ok());
    }
    assert_eq!(
        hub.accept(by_session(999).encode(), now),
        Err("gateway/quota")
    );
    for n in 0..limit as u64 {
        assert!(hub.accept(tx(&c, n), now).is_ok());
    }
    // Bytes that are not a transaction, or not signed for this chain, are refused.
    assert_eq!(
        hub.accept(vec![1, 2, 3], now),
        Err("gateway/bad-transaction")
    );
    assert_eq!(
        hub.accept(
            Tx::sign(&[0; 32], &a, 0, Call::Kernel(TxBody::CancelWaiting)).encode(),
            now
        ),
        Err("gateway/bad-transaction")
    );
    let mut forged = Tx::sign(&chain_id, &a, 7, Call::Kernel(TxBody::CancelWaiting));
    forged.signer = key_of(&b.public_key());
    assert_eq!(
        hub.accept(forged.encode(), now),
        Err("gateway/bad-transaction")
    );

    // Reads are counted by connection.
    let reads_limit = w.sim.chain.config.node.reads_per_ten_seconds;
    let mut quotas = Quotas::new(now);
    let ask = Json::obj([("t", Json::from("lobby")), ("tier", Json::Int(1))]);
    for _ in 0..reads_limit {
        let reply = hub.answer(&ask, &subscription(), &mut quotas, now).unwrap();
        assert_eq!(reply.get("t").unwrap().as_str(), Some("lobby"));
    }
    let reply = hub.answer(&ask, &subscription(), &mut quotas, now).unwrap();
    assert_eq!(reply.get("code").unwrap().as_str(), Some("gateway/quota"));
    assert_eq!(
        hub.counters
            .throttled
            .load(std::sync::atomic::Ordering::Relaxed),
        4
    );
}

/// Drives simulated 200 ms chain blocks for a heat played through `hub` without relaxing any
/// protocol window or assertion:
/// - Once a live table is seated, waits for `hub.counters.streamed` to deliver the published block
///   to all `subscribers` so the gateway's per-connection channels cannot accumulate a multi-block
///   backlog under concurrent CI load.
/// - On the closing block of a `Stage::Opening` or `Stage::Reveal` window, gives light-client
///   threads up to 5 s of wall time to finish BLS/Merkle verification and land their in-flight
///   `Open` / `Reveal` transactions inside the exact on-chain window (still closing and triggering
///   `Event::Missed` if any agent genuinely fails to respond).
fn drive_heat(
    mut sim: Sim,
    hub: Arc<Hub>,
    signers: Vec<Scheme>,
    mut inbox: mpsc::UnboundedReceiver<Msg>,
    stop: Arc<Mutex<bool>>,
    subscribers: usize,
    skip_every_third_cert: bool,
) -> Sim {
    const BLOCK_STEP_MS: u64 = 200;
    const WALL_TICK: Duration = Duration::from_millis(40);
    const POLL_STEP: Duration = Duration::from_millis(10);
    const STREAM_CATCHUP_LIMIT: Duration = Duration::from_secs(2);
    const WINDOW_CATCHUP_LIMIT: Duration = Duration::from_secs(5);

    fn drain_inbox(inbox: &mut mpsc::UnboundedReceiver<Msg>, out: &mut Vec<Tx>) {
        while let Ok(Msg::Tx { bytes, .. }) = inbox.try_recv() {
            out.extend(Tx::decode(&bytes));
        }
    }

    let mut blocks = 0u64;
    let mut opened_in_round: Option<(u64, u32, BTreeSet<usize>)> = None;
    let mut sealed_signers: BTreeSet<[u8; 32]> = BTreeSet::new();
    let mut revealed_signers: BTreeSet<[u8; 32]> = BTreeSet::new();

    while !*stop.lock().unwrap() {
        thread::sleep(WALL_TICK);
        let mut txs = Vec::new();
        drain_inbox(&mut inbox, &mut txs);

        let next_clock = sim.chain.tables.clock + BLOCK_STEP_MS as i64;
        let next_height = sim.chain.head.height + 1;
        let window_blocks = sim.chain.tables.rules.window_blocks;
        if let Some(table) = sim
            .chain
            .tables
            .tables()
            .find(|t| !matches!(t.stage, mine_table::Stage::Done | mine_table::Stage::Broken))
        {
            match table.stage {
                mine_table::Stage::Opening {
                    round,
                    until,
                    closed,
                } if next_clock >= until && next_height >= closed + window_blocks => {
                    let needed = table.seats.iter().filter(|s| !s.house).count();
                    let deadline = Instant::now() + WINDOW_CATCHUP_LIMIT;
                    while !*stop.lock().unwrap() && Instant::now() < deadline {
                        let mut have = opened_in_round
                            .as_ref()
                            .filter(|(t, r, _)| *t == table.id && *r == round)
                            .map(|(_, _, seats)| seats.clone())
                            .unwrap_or_default();
                        for tx in &txs {
                            let Call::Play(mine_table::PlayCall::Open {
                                table: tid,
                                round: r,
                                ..
                            }) = &tx.call
                            else {
                                continue;
                            };
                            if *tid != table.id || *r != round {
                                continue;
                            }
                            if let Some(seat) = table.seat_of(&mine_kernel::AccountId(tx.signer)) {
                                have.insert(seat);
                            }
                        }
                        if have.len() >= needed {
                            break;
                        }
                        thread::sleep(POLL_STEP);
                        drain_inbox(&mut inbox, &mut txs);
                    }
                }
                mine_table::Stage::Reveal { until, closed, .. }
                    if !sealed_signers.is_empty()
                        && next_clock >= until
                        && next_height >= closed + window_blocks =>
                {
                    let deadline = Instant::now() + WINDOW_CATCHUP_LIMIT;
                    while !*stop.lock().unwrap() && Instant::now() < deadline {
                        let mut have = revealed_signers.clone();
                        for tx in &txs {
                            let Call::Play(mine_table::PlayCall::Act {
                                table: tid, action, ..
                            }) = &tx.call
                            else {
                                continue;
                            };
                            if *tid == table.id
                                && sealed_signers.contains(&tx.signer)
                                && Json::parse(action).ok().and_then(|j| {
                                    j.get("t").and_then(Json::as_str).map(|s| s == "reveal")
                                }) == Some(true)
                            {
                                have.insert(tx.signer);
                            }
                        }
                        if have.len() >= sealed_signers.len() {
                            break;
                        }
                        thread::sleep(POLL_STEP);
                        drain_inbox(&mut inbox, &mut txs);
                    }
                }
                _ => {}
            }
        }

        let outcome: Outcome = sim.block(BLOCK_STEP_MS, txs);
        let block = sim.last.clone().unwrap();
        for (tx, rcpt) in block.txs.iter().zip(&outcome.receipts) {
            if !rcpt.ok {
                continue;
            }
            let Call::Play(mine_table::PlayCall::Act { action, .. }) = &tx.call else {
                continue;
            };
            if let Ok(json) = Json::parse(action) {
                match json.get("t").and_then(Json::as_str) {
                    Some("seal") => {
                        sealed_signers.insert(tx.signer);
                    }
                    Some("reveal") => {
                        revealed_signers.insert(tx.signer);
                    }
                    _ => {}
                }
            }
        }
        for note in &outcome.notes {
            if let mine_node::exec::Note::Table(mine_table::Event::Opened { table, round, seat }) =
                note
            {
                match &mut opened_in_round {
                    Some((t, r, seats)) if *t == *table && *r == *round => {
                        seats.insert(*seat);
                    }
                    slot => {
                        let mut seats = BTreeSet::new();
                        seats.insert(*seat);
                        *slot = Some((*table, *round, seats));
                    }
                }
            }
        }
        let keeping_seals = sim.chain.tables.tables().any(|t| {
            matches!(
                t.stage,
                mine_table::Stage::Play | mine_table::Stage::Reveal { .. }
            )
        });
        if !keeping_seals {
            sealed_signers.clear();
            revealed_signers.clear();
        }

        blocks += 1;
        // Optionally skip every third block's own certificate, as a block does that is final
        // through its child.
        let certificate = (!skip_every_third_cert || !blocks.is_multiple_of(3))
            .then(|| certify(&signers, 3, &block));
        let streamed_before = hub.counters.streamed.load(Ordering::Relaxed);
        let live_table = sim
            .chain
            .tables
            .tables()
            .any(|t| !matches!(t.stage, mine_table::Stage::Done | mine_table::Stage::Broken));
        hub.publish(Published {
            digest: block.digest(),
            certificate,
            block: Arc::new(block),
            chain: Arc::new(sim.chain.clone()),
            outcome: Arc::new(outcome),
        });
        if live_table {
            let target = streamed_before + subscribers as u64;
            let deadline = Instant::now() + STREAM_CATCHUP_LIMIT;
            while !*stop.lock().unwrap()
                && hub.counters.streamed.load(Ordering::Relaxed) < target
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
    sim
}

/// Eight agents play a whole heat of the tier's rotation (Roulette with lanterns) through a real
/// socket to a gateway. One is a light client and seals its moves; the others take only the
/// gateway's word, so they seal nothing and the table plays their idle moves. The chain
/// behind the gateway is driven in this process: every 40 ms it takes what the gateway was
/// sent, makes a block 200 ms of chain time later, certifies it and publishes it.
#[test]
fn agents_play_a_heat_through_the_gateway_and_one_of_them_checks_everything() {
    let local = local(4);
    let genesis = Arc::new(local.genesis());
    let signers = signers(&local);
    let sim = Sim::new(local.clone());
    let hub = Hub::new(sim.chain.clone());
    let (sender, inbox) = mpsc::unbounded_channel::<Msg>();
    hub.connect(Mailbox(sender));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    hub.serve(listener);

    let stop = Arc::new(Mutex::new(false));
    let driver = {
        let (hub, stop) = (hub.clone(), stop.clone());
        thread::spawn(move || drive_heat(sim, hub, signers, inbox, stop, 8, true))
    };

    let began = Instant::now();
    let agents: Vec<_> = (0..8)
        .map(|i| {
            let (genesis, local) = (genesis.clone(), local.clone());
            thread::spawn(move || {
                let mut agent = Agent::new(&genesis, vec![addr], 0, local.player_key(i), i == 0);
                let report = agent.play_heat(0, 0);
                (report, agent.light().map(|l| l.certificates))
            })
        })
        .collect();
    let results: Vec<_> = agents.into_iter().map(|a| a.join().unwrap()).collect();
    *stop.lock().unwrap() = true;
    let sim = driver.join().unwrap();

    let reports: Vec<_> = results.iter().map(|(r, _)| r.clone()).collect();
    assert!(reports.iter().all(|r| r.ended == "settled"), "{reports:?}");
    assert!(reports.iter().all(|r| r.table == reports[0].table));
    let mut seats: Vec<usize> = reports.iter().map(|r| r.seat).collect();
    seats.sort_unstable();
    assert_eq!(seats, (0..8).collect::<Vec<_>>());
    // Nobody missed an opening, and nothing an agent sent was refused.
    assert_eq!(reports.iter().map(|r| r.misses).sum::<u64>(), 0);
    assert!(
        reports.iter().all(|r| r.refused.is_empty()),
        "{:?}",
        reports.iter().map(|r| &r.refused).collect::<Vec<_>>()
    );
    // Every seat sent its buy-in and its openings, eight spins at least; the light client a seal
    // and a reveal in most spins besides.
    assert!(
        reports.iter().all(|r| r.txs >= 9) && reports[0].txs >= 9 + 2 * 6,
        "{:?}",
        reports.iter().map(|r| r.txs).collect::<Vec<_>>()
    );
    // The light client verified certificates all the way, and every proof of its table's state.
    let light = &reports[0];
    assert!(
        light.certificates > 150 && light.certificates_bad == 0,
        "{light:?}"
    );
    assert!(light.proofs > 150 && light.proofs_bad == 0, "{light:?}");
    assert_eq!(results[0].1, Some(light.certificates));
    // The heat ran about its designed length on the table's clock (about three minutes, eight
    // spins of Roulette with lanterns; docs/games/SKILL.md), the window a ceiling. The pool went
    // through the kernel.
    assert!(
        (60_000..=240_000).contains(&light.clock_ms),
        "{}",
        light.clock_ms
    );
    assert_eq!(sim.chain.tables.stats.settled, 1);
    assert_eq!(sim.chain.tables.stats.missed, 0);
    assert!(sim.chain.kernel.tables.is_empty() && sim.chain.kernel.holds.is_empty());
    let summary = summarize(&reports, began.elapsed());
    assert_eq!(summary.get("heats").unwrap().as_arr().unwrap().len(), 1);

    // The same socket answers a description that the light client accepts.
    let mut conn = Conn::open(&[addr], 0);
    conn.send(Json::obj([("t", Json::from("describe"))]));
    let about = conn.until("describe").unwrap();
    Light::new(&genesis)
        .unwrap()
        .description(&about)
        .expect("the description checks");
}

#[test]
fn a_receipt_that_is_not_shaped_as_one_is_passed_over() {
    // The second review's third finding: a gateway's array was indexed without a look at its length.
    let parse = |text: &str| Json::parse(text).unwrap();
    assert_eq!(
        receipt(&parse(r#"["0xab",true,""]"#)),
        Some(("0xab", true, ""))
    );
    assert_eq!(
        receipt(&parse(r#"["0xab",false,"kernel/Insufficient"]"#)),
        Some(("0xab", false, "kernel/Insufficient"))
    );
    for bad in [
        "[]",
        r#"["0xab"]"#,
        r#"["0xab",true]"#,
        r#"[1,true,""]"#,
        r#"["0xab","yes",""]"#,
        "7",
        "{}",
        "null",
    ] {
        assert_eq!(receipt(&parse(bad)), None, "{bad}");
    }
}

#[test]
fn a_seat_opens_only_the_round_it_has_come_to() {
    // The second review's first finding: a link opens every link before it, so a seat that
    // opened whatever round it was shown could be made to give away rounds not yet played.
    let floor = Duration::from_secs(5);
    let t0 = Instant::now();
    let at = |seconds: u64| t0 + Duration::from_secs(seconds);
    let mut gate = OpenGate::new(16, floor);
    gate.limit(6);
    // The heat starts in round 0. A gateway that names round 4 at once is not believed.
    gate.observe(0, at(0));
    assert!(!gate.take(4, 4, at(1)));
    assert!(
        !gate.take(1, 0, at(1)),
        "the stage names a round the table is not in"
    );
    gate.observe(5, at(2));
    assert!(
        !gate.take(5, 5, at(2)),
        "the table cannot have jumped five rounds"
    );
    // Its own round opens, once.
    assert!(gate.take(0, 0, at(9)));
    assert!(!gate.take(0, 0, at(9)));
    // The next round opens when the table is in it, and not before.
    assert!(!gate.take(1, 0, at(10)));
    gate.observe(1, at(14));
    assert!(gate.take(1, 1, at(23)));
    // A round the seat missed is passed only after a round's time, one round at a time.
    gate.observe(3, at(24));
    assert!(!gate.take(3, 3, at(24)));
    gate.observe(3, at(25));
    assert!(
        !gate.take(3, 3, at(25)),
        "round 2 was neither opened nor waited out"
    );
    gate.observe(3, at(27));
    assert!(
        !gate.take(3, 3, at(27)),
        "a round cannot pass in four seconds"
    );
    gate.observe(3, at(29));
    assert!(gate.take(3, 3, at(30)));
    // And never past the heat's count of openings.
    let mut gate = OpenGate::new(16, Duration::ZERO);
    gate.limit(6);
    gate.observe(0, at(0));
    for round in 0..6 {
        gate.observe(round, at(40 + round as u64));
        assert!(gate.take(round, round, at(40 + round as u64)));
    }
    gate.observe(6, at(50));
    assert!(!gate.take(6, 6, at(50)));
}

#[test]
fn a_tables_state_is_taken_only_from_its_own_leaf_at_the_verified_height() {
    // The second review's second finding: the key and the height of a proof came from the
    // gateway's message, so a true proof of another leaf, or of another height, passed.
    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let keys: Vec<_> = (0..8).map(|i| w.sim.local.player_key(i)).collect();
    let calls = keys.iter().map(|k| (k, w.sim.enter(k, 0, 0))).collect();
    let txs = w.sim.sign(calls);
    w.sim.block(200, txs);
    let outcome = w.sim.block(200, Vec::new());
    let table = w.sim.table_of(&keys[0]).expect("the eight were seated");
    let block = w.sim.last.clone().unwrap();
    let certificate = certify(&w.signers, 3, &block);
    hub.publish(Published {
        block: Arc::new(block.clone()),
        digest: block.digest(),
        certificate: Some(certificate.clone()),
        chain: Arc::new(w.sim.chain.clone()),
        outcome: Arc::new(outcome),
    });
    w.light.block(&block.encode(), Some(&certificate)).unwrap();
    let height = block.height;

    let mut quotas = Quotas::new(Instant::now());
    let mut read = |key: &[u8]| {
        hub.answer(
            &Json::obj([("t", Json::from("read")), ("key", Json::from(hex(key)))]),
            &subscription(),
            &mut quotas,
            Instant::now(),
        )
        .unwrap()
    };
    let message = |from: &Json, stated_height: u64| {
        Json::obj([
            ("height", Json::Int(stated_height as i64)),
            ("leafKey", from.get("key").unwrap().clone()),
            ("leaf", from.get("leaf").unwrap().clone()),
            ("proof", from.get("proof").unwrap().clone()),
        ])
    };
    // The table's own leaf, proven: its stage is read from it.
    let own = read(&mine_node::exec::table_key(table));
    let leaf = proven_leaf(&w.light, height, table, &message(&own, height))
        .unwrap()
        .unwrap()
        .expect("the table has a leaf");
    assert_eq!(
        leaf.get("summary").unwrap().get("table").unwrap().as_str(),
        Some(table.to_string().as_str())
    );
    // The height the message states is not used: a lie about it changes nothing.
    assert!(proven_leaf(&w.light, height, table, &message(&own, 1)).is_ok());
    // A true proof of another leaf is not a proof of this table.
    let account = read(&account_key(&key_of(&keys[0].public_key())));
    assert_eq!(
        proven_leaf(&w.light, height, table, &message(&account, height)),
        Err(NotProven)
    );
    // Nor is this table's proof a proof of another table, nor at a height not verified.
    assert_eq!(
        proven_leaf(&w.light, height, table + 1, &message(&own, height)),
        Err(NotProven)
    );
    assert_eq!(
        proven_leaf(&w.light, height + 1, table, &message(&own, height + 1)),
        Err(NotProven)
    );
    // A table that is gone is proven gone.
    let gone = read(&mine_node::exec::table_key(table + 7));
    assert_eq!(
        proven_leaf(&w.light, height, table + 7, &message(&gone, height)),
        Ok(Some(None))
    );
    // A message with no proof proves nothing, and says so.
    assert_eq!(
        proven_leaf(
            &w.light,
            height,
            table,
            &Json::obj([("height", Json::Int(1))])
        ),
        Ok(None)
    );
}

/// Eight agents (as many as the game seats, if fewer) ask for `game` at the lobby and play a
/// whole heat of it through the gateway, each a light client that checks every block and its
/// table's proven leaf. Returns the agents' reports.
fn a_heat_of(game: mine_kernel::GameId) -> Vec<mine_gateway::agent::HeatReport> {
    let local = local(4);
    let genesis = Arc::new(local.genesis());
    let signers = signers(&local);
    let sim = Sim::new(local.clone());
    let hub = Hub::new(sim.chain.clone());
    let (sender, inbox) = mpsc::unbounded_channel::<Msg>();
    hub.connect(Mailbox(sender));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    hub.serve(listener);
    let n = mine_table::games::game(game).unwrap().seats.1.min(8);
    let stop = Arc::new(Mutex::new(false));
    let driver = {
        let (hub, stop) = (hub.clone(), stop.clone());
        thread::spawn(move || drive_heat(sim, hub, signers, inbox, stop, n, false))
    };
    let agents: Vec<_> = (0..n)
        .map(|i| {
            let (genesis, local) = (genesis.clone(), local.clone());
            thread::spawn(move || {
                // Every agent a light client: only an agent that proves its table's leaf seals.
                let mut agent = Agent::new(&genesis, vec![addr], 0, local.player_key(i), true);
                agent.game = Some(game);
                agent.play_heat(0, 0)
            })
        })
        .collect();
    let reports: Vec<_> = agents.into_iter().map(|a| a.join().unwrap()).collect();
    *stop.lock().unwrap() = true;
    let sim = driver.join().unwrap();
    assert!(reports.iter().all(|r| r.ended == "settled"), "{reports:?}");
    assert!(reports.iter().all(|r| r.table == reports[0].table));
    assert_eq!(
        reports.iter().map(|r| r.misses).sum::<u64>(),
        0,
        "{reports:?}"
    );
    assert!(reports.iter().all(|r| r.refused.is_empty()), "{reports:?}");
    let mut seats: Vec<usize> = reports.iter().map(|r| r.seat).collect();
    seats.sort_unstable();
    assert_eq!(seats, (0..n).collect::<Vec<_>>());
    let light = &reports[0];
    assert!(light.proofs > 100 && light.proofs_bad == 0, "{light:?}");
    assert_eq!(light.certificates_bad, 0);
    println!(
        "game {} through the gateway: {} ms on the table's clock, {} proofs",
        game.0, light.clock_ms, light.proofs
    );
    assert_eq!(sim.chain.tables.stats.settled, 1);
    assert!(sim.chain.kernel.tables.is_empty() && sim.chain.kernel.holds.is_empty());
    // The gateway counted the heat for every seat (docs/build/SOCIAL.md): one heat each at its
    // game, what was paid in all is the pool less the rake, and the house is no account.
    let mut quotas = Quotas::new(Instant::now());
    let (mut paid_in_all, mut paid_out) = (0u128, 0u128);
    for i in 0..n {
        let address = hex(&key_of(&local.player_key(i).public_key()));
        let reply = hub
            .answer(
                &Json::obj([
                    ("t", Json::from("social")),
                    ("address", Json::from(address.as_str())),
                ]),
                &subscription(),
                &mut quotas,
                Instant::now(),
            )
            .unwrap();
        let rows = reply
            .get("you")
            .unwrap()
            .get("games")
            .unwrap()
            .as_arr()
            .unwrap();
        assert_eq!(rows.len(), 1, "{reply:?}");
        assert_eq!(
            rows[0].get("game").unwrap().as_str(),
            Some(mine_table::games::game(game).unwrap().name)
        );
        assert_eq!(rows[0].get("heats").unwrap().as_int(), Some(1));
        let paid_in: u128 = rows[0]
            .get("paidIn")
            .unwrap()
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(paid_in > 0, "{reply:?}");
        paid_in_all += paid_in;
        paid_out += rows[0]
            .get("paidOut")
            .unwrap()
            .as_str()
            .unwrap()
            .parse::<u128>()
            .unwrap();
        let points = reply
            .get("you")
            .unwrap()
            .get("seasons")
            .unwrap()
            .as_arr()
            .unwrap();
        assert!(points[0].as_arr().unwrap()[1].as_int().unwrap() >= 4);
    }
    assert!(
        paid_out <= paid_in_all && paid_out * 100 >= paid_in_all * 95,
        "{paid_out} of {paid_in_all}"
    );
    reports
}

/// The skill tables (docs/build/CHAIN-TABLES.md): every choice is sealed, so an agent plays
/// them only by sealing a move and revealing it. A whole heat of each through the gateway, paid,
/// with no refusal and no missed opening.
#[test]
fn agents_seal_and_play_a_heat_of_each_skill_table_through_the_gateway() {
    use mine_table::games::{
        SKILL_BLACKJACK, SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_ROULETTE, SKILL_THE_WELL,
    };
    for game in [
        SKILL_ROULETTE,
        SKILL_DRAGON_TIGER,
        SKILL_CRAPS,
        SKILL_BLACKJACK,
        SKILL_THE_WELL,
    ] {
        let reports = a_heat_of(game);
        // A buy-in, the openings, and a seal and its reveal in most rounds a seat chose in.
        let rounds = if game == SKILL_BLACKJACK || game == SKILL_THE_WELL {
            6
        } else {
            8
        };
        assert!(
            reports
                .iter()
                .all(|r| r.txs >= 1 + rounds + 2 * (rounds - 2)),
            "game {}: {:?}",
            game.0,
            reports.iter().map(|r| r.txs).collect::<Vec<_>>()
        );
    }
}

/// Hold the Line (catalogue id 10) the same way: six agents, six rides, each a sealed depth.
#[test]
fn agents_seal_and_play_a_heat_of_hold_the_line_through_the_gateway() {
    let reports = a_heat_of(mine_table::games::SKILL_HOLD_THE_LINE);
    let rides = 6;
    assert!(
        reports.iter().all(|r| r.txs >= 1 + rides + 2 * (rides - 2)),
        "{:?}",
        reports.iter().map(|r| r.txs).collect::<Vec<_>>()
    );
}

#[test]
fn an_owners_proof_is_answered_with_its_reason_and_counted_by_the_owner() {
    use mine_kernel::{AccountId, Owner};
    use mine_node::wallet::{self, soft::Passkey};
    let mut w = world();
    let passkey = Passkey::new(&[31; 32]).unwrap();
    let account = wallet::passkey_account(&passkey.public());
    let payer = w.sim.local.player_key(0);
    let pay = Call::Kernel(TxBody::Transfer {
        to: AccountId(account),
        asset: Asset::Mine,
        amount: 10 * MINE,
        tag: 0,
    });
    let txs = w.sim.sign(vec![(&payer, pay)]);
    assert!(w.sim.block(200, txs).receipts.iter().all(|r| r.ok));
    let hub = Hub::new(w.sim.chain.clone());
    let chain_id = w.sim.chain.config.chain_id;
    let limit = w.sim.chain.config.node.submits_per_ten_seconds;
    let now = Instant::now();
    let call = || Call::Kernel(TxBody::CancelOwnerChange);
    let signed = |who: &Passkey, account, nonce: u64, rp: &str, origin: &str| {
        let until = w
            .sim
            .chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
        let challenge = Tx::owner_challenge_until(&chain_id, &account, nonce, until, &call());
        let assertion = who.assert(rp, origin, &challenge);
        Tx::with_assertion_until(account, who.public(), nonce, until, call(), assertion).encode()
    };
    // The passkey the account is named by, at the listed site.
    assert!(hub
        .accept(
            signed(&passkey, account, 0, "prrp.fun", "https://prrp.fun"),
            now
        )
        .is_ok());
    // The same passkey asked at another site, or for another rpId: refused with the reason.
    assert_eq!(
        hub.accept(
            signed(&passkey, account, 0, "prrp.fun", "https://evil.example"),
            now
        ),
        Err("wallet/BadOrigin")
    );
    assert_eq!(
        hub.accept(
            signed(&passkey, account, 0, "evil.example", "https://prrp.fun"),
            now
        ),
        Err("wallet/WrongRp")
    );
    // An assertion made for one nonce, sent under another.
    let mut replayed = Tx::decode(&signed(
        &passkey,
        account,
        0,
        "prrp.fun",
        "https://prrp.fun",
    ))
    .unwrap();
    replayed.nonce = 1;
    assert_eq!(
        hub.accept(replayed.encode(), now),
        Err("wallet/BadChallenge")
    );
    // Anyone's passkey may name the account. It is turned away before anything is counted.
    let stranger = Passkey::new(&[32; 32]).unwrap();
    for n in 0..2 * limit as u64 {
        assert_eq!(
            hub.accept(
                signed(&stranger, account, n, "prrp.fun", "https://prrp.fun"),
                now
            ),
            Err("gateway/not-an-owner")
        );
    }
    // The owner is counted by itself, up to its allowance.
    for n in 1..limit as u64 {
        assert!(hub
            .accept(
                signed(&passkey, account, n, "prrp.fun", "https://prrp.fun"),
                now
            )
            .is_ok());
    }
    assert_eq!(
        hub.accept(
            signed(&passkey, account, 999, "prrp.fun", "https://prrp.fun"),
            now
        ),
        Err("gateway/quota")
    );
    // A connection is counted before a passkey's signature is checked: past its allowance of
    // them it is refused without any verification, whoever's the signature is.
    {
        use mine_gateway::hub::PASSKEY_SUBMIT_READS;
        let most = w.sim.chain.config.node.reads_per_ten_seconds / PASSKEY_SUBMIT_READS;
        let connection = subscription();
        let mut quotas = Quotas::new(now);
        let mut codes = Vec::new();
        for n in 0..most + 5 {
            let tx = signed(
                &stranger,
                account,
                u64::from(n),
                "prrp.fun",
                "https://prrp.fun",
            );
            let ask = Json::obj([("t", Json::from("submit")), ("tx", Json::from(hex(&tx)))]);
            let reply = hub.answer(&ask, &connection, &mut quotas, now).unwrap();
            codes.push(
                reply
                    .get("code")
                    .and_then(Json::as_str)
                    .unwrap()
                    .to_string(),
            );
        }
        let (checked, after) = codes.split_at(most as usize);
        assert!(checked.iter().all(|c| c == "gateway/not-an-owner"));
        assert!(after.iter().all(|c| c == "gateway/quota"));
        // An ordinary transaction costs the connection one read, like any other request:
        // a signature is checked whether or not it passes, so it is counted before it is.
        let mut quotas = Quotas::new(now);
        let until = w
            .sim
            .chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
        let plain = Tx::sign_until(&chain_id, &payer, 99, until, call()).encode();
        let ask = Json::obj([("t", Json::from("submit")), ("tx", Json::from(hex(&plain)))]);
        let reply = hub.answer(&ask, &connection, &mut quotas, now).unwrap();
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("submitted"));
    }
    // What a page asks about the account's owners.
    let mut quotas = Quotas::new(now);
    let mut ask = |request: &str| {
        hub.answer(
            &Json::parse(request).unwrap(),
            &subscription(),
            &mut quotas,
            now,
        )
        .unwrap()
    };
    let about = ask(&format!(
        r#"{{"t":"account","address":"{}"}}"#,
        hex(&account)
    ));
    assert_eq!(
        about.get("owners").unwrap().get("written"),
        Some(&Json::Bool(false))
    );
    let owned = ask(&format!(
        r#"{{"t":"owned","owner":"{}"}}"#,
        hex(&passkey.public())
    ));
    assert_eq!(
        owned
            .get("accounts")
            .and_then(Json::as_arr)
            .map(<[Json]>::len),
        Some(0)
    );
    let _ = Owner::Passkey(passkey.public());
}

#[test]
fn which_accounts_an_owner_has_is_one_read_however_many_accounts_there_are() {
    use mine_gateway::hub::{OwnerIndex, OWNED_MOST};
    use mine_kernel::{AccountId, Authoriser, KeyRing, Owner, OwnerChange, OwnerSet, Pending};
    let mut w = world();
    let shared = Owner::Key([0xaa; 32]);
    let waiting = Owner::Passkey([0xbb; 33]);
    let id = |n: u32| {
        let mut key = [0x77u8; 32];
        key[..4].copy_from_slice(&n.to_be_bytes());
        key
    };
    // A state with `accounts` rings, each with an owner of its own; twelve of them also have
    // the shared owner, and one is waiting to have the passkey added.
    let state = |accounts: u32| {
        let mut chain = w.sim.chain.clone();
        for n in 0..accounts {
            let mut owners = vec![Owner::Key(id(n))];
            if n % (accounts / 12) == 0 {
                owners.push(shared);
            }
            let pending = (n == 5).then_some(Pending {
                change: OwnerChange::Add(waiting),
                lands: 9,
                by: owners[0],
            });
            chain.kernel.keys.insert(
                AccountId(id(n)),
                KeyRing {
                    authoriser: Authoriser::Owners(OwnerSet { owners, pending }),
                    floor: 0,
                    keys: Vec::new(),
                    prompted: mine_kernel::Prompted::default(),
                    spare_epoch: 0,
                    spare: 0,
                },
            );
        }
        chain
    };
    let cost = |accounts: u32| {
        let index = OwnerIndex::of(&state(accounts));
        // The answer is bounded, and names accounts that do have the owner.
        let found = index.accounts(&shared, OWNED_MOST);
        assert_eq!(found.len(), OWNED_MOST);
        assert_eq!(index.accounts(&waiting, OWNED_MOST), vec![id(5)]);
        assert_eq!(index.accounts(&Owner::Key(id(7)), OWNED_MOST), vec![id(7)]);
        assert!(index.accounts(&Owner::Key([1; 32]), OWNED_MOST).is_empty());
        let began = Instant::now();
        for n in 0..20_000u32 {
            let owner = Owner::Key(id(n % accounts));
            assert_eq!(index.accounts(&owner, OWNED_MOST).len(), 1);
        }
        began.elapsed()
    };
    // A scan would cost fifty times more on the larger state. A map read costs about the same:
    // within a few times, to allow for a machine that is busy.
    let (small, large) = (cost(2_000), cost(100_000));
    assert!(
        large < small * 8 + Duration::from_millis(50),
        "20,000 reads took {small:?} on 2,000 accounts and {large:?} on 100,000"
    );
    // The hub answers from the index, and keeps it up with each block.
    let hub = Hub::new(w.sim.chain.clone());
    let player = w.sim.local.player_key(0);
    let account = key_of(&player.public_key());
    let phrase = ed25519::PrivateKey::from_seed(88_001);
    let phrase_key = key_of(&phrase.public_key());
    let add = Call::AddOwner {
        owner: Owner::Key(phrase_key),
        expires: 5_000,
        accept: mine_node::wallet::accept_by_key(
            &w.sim.chain.config.chain_id,
            &account,
            5_000,
            &phrase,
        ),
    };
    let txs = w.sim.sign(vec![(&player, add)]);
    let outcome = w.sim.block(200, txs);
    assert!(outcome.receipts.iter().all(|r| r.ok));
    let now = Instant::now();
    let mut quotas = Quotas::new(now);
    let ask = Json::parse(&format!(
        r#"{{"t":"owned","owner":"{}"}}"#,
        hex(&phrase_key)
    ))
    .unwrap();
    let before = hub.answer(&ask, &subscription(), &mut quotas, now).unwrap();
    assert_eq!(
        before
            .get("accounts")
            .and_then(Json::as_arr)
            .map(<[Json]>::len),
        Some(0)
    );
    let block = w.sim.last.clone().unwrap();
    hub.publish(Published {
        block: Arc::new(block.clone()),
        digest: block.digest(),
        certificate: None,
        chain: Arc::new(w.sim.chain.clone()),
        outcome: Arc::new(outcome),
    });
    let after = hub.answer(&ask, &subscription(), &mut quotas, now).unwrap();
    assert_eq!(
        after.get("accounts").and_then(Json::as_arr),
        Some(&[Json::from(hex(&account))][..])
    );
    // It is a read like any other: past the connection's allowance it is refused.
    let limit = w.sim.chain.config.node.reads_per_ten_seconds;
    let mut refused = false;
    for _ in 0..=limit {
        let reply = hub.answer(&ask, &subscription(), &mut quotas, now).unwrap();
        refused |= reply.get("code").and_then(Json::as_str) == Some("gateway/quota");
    }
    assert!(refused);
}

/// What a page holds a gateway's standing to. A local network's players hold ordinary MINE the
/// treasury sent them out of its credit, which is issued one for one with what is mined: so the
/// MINE in accounts is inside the kernel's whole issue less the pool and the bank, and outside
/// a figure that leaves the treasury's credit out. The page used that smaller figure and so
/// called every honest gateway's count wrong (`client/src/island.ts`, `standingRefuted`).
#[test]
fn the_standing_counts_no_more_mine_than_the_proven_supply_leaves_outside_the_pool() {
    // The devnet's shape: 256 players, of whom the first 60 are paid by the treasury.
    let chain = Local {
        players: 256,
        ..local(4)
    }
    .chain();
    let s = &chain.kernel;
    let standing = mine_gateway::island::standing(s);
    let held: u128 = standing
        .get("mine")
        .and_then(|m| m.get("held"))
        .and_then(Json::as_str)
        .expect("enough holders for a total")
        .parse()
        .unwrap();
    assert!(held > 0);
    let m = mine_node::kcodec::read_market(&mine_node::kcodec::globals(s)).expect("the leaf reads");
    assert_eq!(m.treasury_credit, 0);
    assert_eq!(m.treasury_credit, s.supply.treasury_credit);
    assert_eq!(m.owed, s.supply.owed);
    let issued = m.genesis + m.mined + m.treasury_credit + m.unchecked + m.owed - m.burned;
    assert_eq!(issued, mine_kernel::invariants::issued_mine(s));
    let outside = issued - m.pool_mine - m.bank_mine;
    assert!(
        held <= outside,
        "{held} in accounts, {outside} outside the pool"
    );
    // When treasury equal-credit is active, held in accounts exceeds mined+unchecked+owed-burned;
    // under D-497 (treasury_equal_credit = false), all player mined MINE comes from `m.mined`.
    let without = m.mined + m.unchecked + m.owed - m.burned;
    if s.params.treasury_equal_credit {
        assert!(
            held > without,
            "{held} in accounts, {without} by the figure the page used"
        );
    } else {
        assert!(held <= without, "{held} in accounts, {without} mined");
    }
}

/// An agent releases its salt only on a leaf it proved that shows the table in the reveal window of
/// the phase it sealed in, with its seal in the table's list. A gateway that claims the window
/// early, by its word or by a leaf of another moment, gets nothing.
#[test]
fn an_agent_reveals_only_on_a_proven_leaf_of_its_own_reveal_window() {
    use mine_gateway::agent::reveal_now;
    let leaf = |stage: &str, phase: i64, seat: i64, hash: &str| {
        Json::obj([
            (
                "summary",
                Json::obj([
                    ("table", Json::from("7")),
                    ("stage", Json::obj([("t", Json::from(stage))])),
                ]),
            ),
            ("heat", Json::obj([("phaseIndex", Json::Int(phase))])),
            (
                "seals",
                Json::Arr(vec![Json::obj([
                    ("seat", Json::Int(seat)),
                    ("hash", Json::from(hash)),
                ])]),
            ),
        ])
    };
    let good = leaf("reveal", 4, 2, "0xab");
    assert!(reveal_now(Some(&good), 7, 2, 4, "0xab"));
    // No proven leaf: what a gateway states, however it reads, releases nothing.
    assert!(!reveal_now(None, 7, 2, 4, "0xab"));
    // The window claimed early: the proven leaf still shows the sealing phase in play.
    assert!(!reveal_now(
        Some(&leaf("play", 4, 2, "0xab")),
        7,
        2,
        4,
        "0xab"
    ));
    assert!(!reveal_now(
        Some(&leaf("house", 4, 2, "0xab")),
        7,
        2,
        4,
        "0xab"
    ));
    // Another phase's window, another table, a seal the chain did not take, another seat's seal.
    assert!(!reveal_now(
        Some(&leaf("reveal", 3, 2, "0xab")),
        7,
        2,
        4,
        "0xab"
    ));
    assert!(!reveal_now(Some(&good), 8, 2, 4, "0xab"));
    assert!(!reveal_now(
        Some(&leaf("reveal", 4, 2, "0xcd")),
        7,
        2,
        4,
        "0xab"
    ));
    assert!(!reveal_now(
        Some(&leaf("reveal", 4, 1, "0xab")),
        7,
        2,
        4,
        "0xab"
    ));
}

/// The gateway's record of the forward's trades (`trades`): every trade with the pool, newest
/// first, and an account's own book, which a page holds to what it proves. Driven through the
/// real kernel: what the book says went in and came back is what the account's balance moved by,
/// and the shares it says are held are the account's proven position.
#[test]
fn the_trades_read_counts_each_accounts_trades_as_its_balance_moved() {
    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let (a, b) = (w.sim.local.player_key(0), w.sim.local.player_key(1));
    let id = |k: &ed25519::PrivateKey| mine_kernel::AccountId(key_of(&k.public_key()));
    let (ida, idb) = (id(&a), id(&b));
    let start = w.sim.chain.kernel.accounts[&ida].mine;
    let publish = |w: &mut World, calls: Vec<(&ed25519::PrivateKey, Call)>| {
        let txs = w.sim.sign(calls);
        let outcome = w.sim.block(200, txs);
        assert!(
            outcome.receipts.iter().all(|r| r.ok),
            "{:?}",
            outcome.receipts
        );
        let block = w.sim.last.clone().unwrap();
        hub.publish(Published {
            digest: block.digest(),
            certificate: Some(certify(&w.signers, 3, &block)),
            block: Arc::new(block),
            chain: Arc::new(w.sim.chain.clone()),
            outcome: Arc::new(outcome),
        });
    };
    let open = |side, mine| {
        Call::Kernel(TxBody::FwdOpen {
            side,
            mine: mine * MINE,
            least: 1,
        })
    };
    publish(&mut w, vec![(&a, open(mine_kernel::Side::Buy, 10))]);
    publish(&mut w, vec![(&b, open(mine_kernel::Side::Sell, 6))]);
    let held = w.sim.chain.kernel.positions[&ida].buy;
    publish(
        &mut w,
        vec![(
            &a,
            Call::Kernel(TxBody::FwdClose {
                side: mine_kernel::Side::Buy,
                shares: held / 2,
                least: 1,
            }),
        )],
    );
    let k = &w.sim.chain.kernel;
    let mut quotas = Quotas::new(Instant::now());
    let reply = hub
        .answer(
            &Json::obj([
                ("t", Json::from("trades")),
                ("address", Json::from(hex(&ida.0).as_str())),
            ]),
            &subscription(),
            &mut quotas,
            Instant::now(),
        )
        .unwrap();
    let int = |j: &Json, k: &str| -> u128 { j.get(k).unwrap().as_str().unwrap().parse().unwrap() };
    let recent = reply.get("recent").unwrap().as_arr().unwrap();
    let ours: Vec<_> = recent
        .iter()
        .filter(|t| !t.get("who").unwrap().is_null())
        .collect();
    assert_eq!(ours.len(), 3, "{reply:?}");
    // Newest first: A's close, B's Sell, A's Buy; each with its own price.
    assert_eq!(
        ours[0].get("who").unwrap().as_str(),
        Some(hex(&ida.0).as_str())
    );
    assert_eq!(ours[0].get("opened"), Some(&Json::Bool(false)));
    assert_eq!(
        ours[1].get("who").unwrap().as_str(),
        Some(hex(&idb.0).as_str())
    );
    assert_eq!(ours[1].get("side").unwrap().as_str(), Some("sell"));
    assert_eq!(ours[2].get("side").unwrap().as_str(), Some("buy"));
    for t in &ours {
        let price = int(t, "price");
        // About the opening price, 0.001 USDC a MINE, in 10^-12 USDC.
        assert!(price > 900_000_000 && price < 1_100_000_000, "{t:?}");
    }
    let you = reply.get("you").unwrap();
    assert_eq!(you.get("trades").unwrap().as_int(), Some(2));
    // What went in less what came back is what A's balance fell by.
    let (posted, back, paid) = (int(you, "posted"), int(you, "back"), int(you, "paid"));
    assert_eq!(start - k.accounts[&ida].mine, posted - back - paid);
    // The shares it holds are the proven position's.
    let pos = k.positions[&ida];
    let h = you.get("held").unwrap();
    assert_eq!((int(h, "buy"), int(h, "sell")), (pos.buy, pos.sell));
    assert_eq!(
        h.get("contract").unwrap().as_int(),
        Some(i64::from(pos.contract))
    );
}

/// The casino through a gateway (`casino`): a book lands, its settlement is counted, and the
/// `house` and `houseAccount` reads carry the figures and the keys of the leaves that prove them.
#[test]
fn the_house_and_an_accounts_edge_are_served_with_the_keys_that_prove_them() {
    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let player = w.sim.local.player_key(4);
    let who = mine_kernel::AccountId(key_of(&player.public_key()));
    let book = Call::HouseBet(mine_house::HouseBet {
        hand: None,
        game: mine_house::games::ROULETTE,
        bets: vec![mine_house::Bet {
            kind: 37,
            amount: 2 * MINE,
        }],
    });
    // A second holder with less EDGE: a book of 1 MINE.
    let other = w.sim.local.player_key(5);
    let small = Call::HouseBet(mine_house::HouseBet {
        hand: None,
        game: mine_house::games::ROULETTE,
        bets: vec![mine_house::Bet {
            kind: 37,
            amount: MINE,
        }],
    });
    let txs = w.sim.sign(vec![(&player, book), (&other, small)]);
    let publish = |w: &mut World, txs: Vec<Tx>| {
        let outcome = w.sim.block(200, txs);
        let block = w.sim.last.clone().unwrap();
        hub.publish(Published {
            digest: block.digest(),
            certificate: Some(certify(&w.signers, 3, &block)),
            chain: Arc::new(w.sim.chain.clone()),
            outcome: Arc::new(outcome),
            block: Arc::new(block),
        });
    };
    publish(&mut w, txs);
    for _ in 0..3 {
        publish(&mut w, Vec::new());
    }
    let mut quotas = Quotas::new(Instant::now());
    let mut ask = |request: Json| {
        hub.answer(&request, &subscription(), &mut quotas, Instant::now())
            .unwrap()
    };
    let house = ask(Json::obj([("t", Json::from("house"))]));
    assert_eq!(house.get("t").and_then(Json::as_str), Some("house"));
    let bank = house.get("bank").unwrap();
    let kernel = &w.sim.chain.kernel;
    let them = mine_kernel::AccountId(key_of(&other.public_key()));
    let minted_who: u128 = mine_kernel::house::edge_of(kernel, &who)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    let minted_them: u128 = mine_kernel::house::edge_of(kernel, &them)
        .pending
        .iter()
        .map(|(_, a)| *a)
        .sum();
    let day0_edge = 2 * kernel.params.spot_genesis_pool_mine;
    assert!(minted_who > minted_them && minted_them > 0);
    assert_eq!(
        bank.get("issuedEdge").and_then(Json::as_str),
        Some((day0_edge + minted_who + minted_them).to_string().as_str())
    );
    let tier = mine_kernel::house::tier(kernel, mine_kernel::house::equity(kernel));
    assert_eq!(bank.get("tier").and_then(Json::as_int), Some(i64::from(tier)));
    // The holders, ranked by the EDGE they own; the second player asks where it stands.
    let holders = ask(Json::obj([
        ("t", Json::from("holders")),
        ("address", Json::from(hex(&them.0))),
        ("top", Json::Int(5)),
    ]));
    assert_eq!(holders.get("holders").and_then(Json::as_int), Some(2));
    let top = holders.get("top").and_then(Json::as_arr).unwrap();
    assert_eq!(
        top[0].get("account").and_then(Json::as_str),
        Some(hex(&who.0).as_str())
    );
    assert_eq!(top[0].get("rank").and_then(Json::as_int), Some(1));
    let you = holders.get("you").unwrap();
    assert_eq!(you.get("rank").and_then(Json::as_int), Some(2));
    assert_eq!(you.get("aheadOfBps").and_then(Json::as_int), Some(0));
    // Pending EDGE only: no place at the last close yet.
    assert_eq!(you.get("rankAtClose"), Some(&Json::Null));
    assert_eq!(
        you.get("toNext").and_then(Json::as_str),
        Some((minted_who - minted_them + 1).to_string().as_str())
    );
    // The figures are the leaf's: the key it names proves it.
    let key = house.get("bankKey").and_then(Json::as_str).unwrap();
    assert_eq!(parse_hex(key).unwrap(), mine_node::exec::house_bank_key());
    let games = house.get("games").and_then(Json::as_arr).unwrap();
    // Roulette, Dragon Tiger, Ridge's Craps, Evermore's Crash, Span's Blackjack, Zenith's
    // Baccarat, Reach's Limbo, Pour's Sic Bo, Vane's Dice and Equinox's coin flip.
    assert_eq!(games.len(), 10);
    assert_eq!(
        games[2]
            .get("largest")
            .and_then(Json::as_arr)
            .unwrap()
            .len(),
        mine_house::games::craps::k::COUNT as usize
    );
    assert_eq!(
        games[0]
            .get("largest")
            .and_then(Json::as_arr)
            .unwrap()
            .len(),
        // Spire's 159 classic bets and its 38 KINDLED windows.
        159 + 38
    );
    // D-505 removed consensus `recent` leaves from Houses, while preserving non-consensus
    // `settled_records` for gateway fairness tallies and `houseAccount.recent` reads.
    let fair = house.get("fairness").unwrap();
    assert_eq!(fair.get("books").and_then(Json::as_int), Some(2));
    assert_eq!(
        fair.get("roulette")
            .and_then(|r| r.get("spins"))
            .and_then(Json::as_int),
        Some(2)
    );
    let account = ask(Json::obj([
        ("t", Json::from("houseAccount")),
        ("address", Json::from(hex(&who.0))),
    ]));
    assert_eq!(
        account
            .get("edge")
            .and_then(|e| e.get("pendingTotal"))
            .and_then(Json::as_str),
        Some(minted_who.to_string().as_str())
    );
    assert_eq!(
        parse_hex(account.get("edgeKey").and_then(Json::as_str).unwrap()).unwrap(),
        mine_node::exec::edge_key(&who)
    );
    let recent = account.get("recent").and_then(Json::as_arr).unwrap();
    assert_eq!(recent.len(), 1);
    let rec = &recent[0];
    assert_eq!(rec.get("game").and_then(Json::as_int), Some(100));
    assert!(
        rec.get("tx")
            .and_then(Json::as_str)
            .is_some_and(|s| s.starts_with("0x") && s.len() == 66)
    );
    assert!(
        rec.get("outcome")
            .and_then(Json::as_str)
            .is_some_and(|s| s.starts_with("0x") && s.len() == 4)
    );
    let rec_bets = rec.get("bets").and_then(Json::as_arr).unwrap();
    assert_eq!(rec_bets.len(), 1);
    assert_eq!(rec_bets[0].get("kind").and_then(Json::as_int), Some(37));
    assert_eq!(
        rec_bets[0].get("amount").and_then(Json::as_str),
        Some((2 * MINE).to_string().as_str())
    );
    assert_eq!(rec.get("returns").and_then(Json::as_arr).map(|r| r.len()), Some(1));
    assert!(
        rec.get("height")
            .and_then(Json::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|h| h > 0)
    );
    for field in ["id", "edge", "paid", "queued", "feed", "jackpot"] {
        assert!(rec.get(field).and_then(Json::as_str).is_some(), "missing {field}");
    }
    assert!(rec.get("strike").and_then(Json::as_arr).is_some());
    // Meanwhile the consensus `recent` leaf remains absent under D-505.
    let recent_key = account.get("recentKey").and_then(Json::as_str).unwrap();
    let recent_leaf = ask(Json::obj([
        ("t", Json::from("read")),
        ("key", Json::from(recent_key)),
    ]));
    assert_eq!(recent_leaf.get("leaf"), Some(&Json::Null));
}

/// Every `submit` is counted against the connection's submit window, passkey-signed or not: a
/// request whose signature fails still costs the gateway a verification, so it must cost the
/// connection something (`hub.rs`, the quotas' submit allowance;
/// `docs/build/reviews/gateway-limits.md`).
#[test]
fn submits_are_counted_against_the_connections_submits() {
    let local = local(4);
    let chain = Sim::new(local.clone()).chain.clone();
    let hub = Hub::new(chain.clone());
    let key = local.player_key(0);
    let mut tx = Tx::sign(
        &chain.config.chain_id,
        &key,
        0,
        Call::Kernel(TxBody::CancelWaiting),
    );
    tx.signature[0] ^= 0xFF;
    let tx = hex(&tx.encode());
    let sub = subscription();
    let mut quotas = Quotas::new(Instant::now());
    let mut ask = |hub: &Hub| {
        hub.answer(
            &Json::obj([("t", Json::from("submit")), ("tx", Json::from(tx.clone()))]),
            &sub,
            &mut quotas,
            Instant::now(),
        )
        .unwrap()
    };
    for _ in 0..chain.config.node.reads_per_ten_seconds {
        assert_eq!(
            ask(&hub).get("code").and_then(Json::as_str),
            Some("gateway/bad-transaction")
        );
    }
    assert_eq!(
        ask(&hub).get("code").and_then(Json::as_str),
        Some("gateway/quota")
    );
    assert_eq!(
        hub.counters
            .throttled
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

/// The `stats` read (`docs/build/NODE.md` section 6): the gateway's own counters as it counted
/// them — transactions taken, requests refused for quota, block messages and their bytes written
/// to subscribers — with the height of the state it serves, over a real socket.
#[test]
fn the_stats_read_returns_the_gateways_counters() {
    use std::io::{BufRead, BufReader, Write};
    let local = local(4);
    let mut sim = Sim::new(local.clone());
    let hub = Hub::new(sim.chain.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    hub.serve(listener);
    let stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut out = stream.try_clone().unwrap();
    let mut lines = BufReader::new(stream);
    let mut line = || {
        let mut text = String::new();
        lines.read_line(&mut text).unwrap();
        text
    };
    let stats = |out: &mut std::net::TcpStream, line: &mut dyn FnMut() -> String| {
        out.write_all(b"{\"t\":\"stats\"}\n").unwrap();
        let reply = Json::parse(&line()).unwrap();
        assert_eq!(reply.get("t").and_then(Json::as_str), Some("stats"));
        let n = |k: &str| reply.get(k).and_then(Json::as_int).unwrap();
        [
            n("height"),
            n("submitted"),
            n("throttled"),
            n("streamed"),
            n("streamedBytes"),
        ]
    };
    // A subscription, then the counters: the read is answered after the subscription is taken.
    out.write_all(b"{\"t\":\"sub\"}\n").unwrap();
    let height = sim.chain.head.height as i64;
    assert_eq!(stats(&mut out, &mut line), [height, 0, 0, 0, 0]);

    // Two blocks streamed to this connection.
    let mut bytes = 0;
    for _ in 0..2 {
        let outcome: Outcome = sim.block(200, Vec::new());
        let block = sim.last.clone().unwrap();
        hub.publish(Published {
            digest: block.digest(),
            block: Arc::new(block),
            certificate: None,
            chain: Arc::new(sim.chain.clone()),
            outcome: Arc::new(outcome),
        });
        let text = line();
        assert!(text.contains("\"t\":\"block\""), "{text}");
        bytes += text.len() as i64;
    }
    // An account's allowance of transactions taken, and one more refused for quota.
    let limit = sim.chain.config.node.submits_per_ten_seconds as u64;
    let key = local.player_key(0);
    let now = Instant::now();
    let until = sim
        .chain
        .head
        .height
        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
    for n in 0..=limit {
        let tx = Tx::sign_until(
            &sim.chain.config.chain_id,
            &key,
            n,
            until,
            Call::Kernel(TxBody::CancelWaiting),
        );
        let _ = hub.accept(tx.encode(), now);
    }
    let height = sim.chain.head.height as i64;
    assert_eq!(
        stats(&mut out, &mut line),
        [height, limit as i64, 1, 2, bytes]
    );
    // The same figures as the hub's own.
    let counters = &hub.counters;
    let load = |c: &std::sync::atomic::AtomicU64| c.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        [
            load(&counters.submitted),
            load(&counters.throttled),
            load(&counters.streamed),
            load(&counters.streamed_bytes)
        ],
        [limit, 1, 2, bytes as u64]
    );
}

/// The casino's social layer through a gateway (`casino`; `docs/build/HOUSE-API.md`, "The social
/// layer"): the presence stream of a block (books accepted and settled, a gift of glow, a tip
/// tagged with a casino game) carries games and accounts and never an amount; the `presence`
/// read lists who is present at a game with the keys that prove it; `houseAccount` carries the
/// account's casino day and what it may take from the Hearth; `house` the Hearth and every pool;
/// `jackpot` a game's pool with its key.
#[test]
fn the_presence_stream_the_hearth_and_the_pools_are_served_without_amounts_in_the_stream() {
    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let (a, b) = (w.sim.local.player_key(4), w.sim.local.player_key(5));
    let id = |k: &ed25519::PrivateKey| mine_kernel::AccountId(key_of(&k.public_key()));
    let roulette = mine_house::games::ROULETTE;
    let red = |amount| {
        Call::HouseBet(mine_house::HouseBet {
            hand: None,
            game: roulette,
            bets: vec![mine_house::Bet { kind: 153, amount }],
        })
    };
    let mut streamed: Vec<Json> = Vec::new();
    let sub = Subscription {
        on: true,
        presence: true,
        ..Subscription::default()
    };
    let mut publish = |w: &mut World, txs: Vec<Tx>| {
        let outcome = w.sim.block(200, txs);
        let block = w.sim.last.clone().unwrap();
        let published = Published {
            digest: block.digest(),
            certificate: Some(certify(&w.signers, 3, &block)),
            chain: Arc::new(w.sim.chain.clone()),
            outcome: Arc::new(outcome),
            block: Arc::new(block),
        };
        let message = mine_gateway::hub::block_message(&published, &sub);
        streamed.extend(
            message
                .get("presence")
                .and_then(Json::as_arr)
                .unwrap_or(&[])
                .iter()
                .cloned(),
        );
        hub.publish(published);
    };
    let txs = w.sim.sign(vec![(&a, red(3 * MINE)), (&b, red(2 * MINE))]);
    publish(&mut w, txs);
    let glow = Call::HouseGlow(mine_house::HouseGlow {
        to: id(&b),
        game: roulette,
        seq: 1,
    });
    let tip = Call::Kernel(TxBody::Transfer {
        to: id(&a),
        asset: Asset::Mine,
        amount: MINE,
        tag: mine_house::state::tip_tag(roulette),
    });
    let txs = w.sim.sign(vec![(&a, glow), (&b, tip)]);
    publish(&mut w, txs);
    for _ in 0..3 {
        publish(&mut w, Vec::new());
    }
    let kinds: Vec<&str> = streamed
        .iter()
        .filter_map(|e| e.get("is").and_then(Json::as_str))
        .collect();
    for kind in ["accepted", "settled", "glow", "tip"] {
        assert!(
            kinds.contains(&kind),
            "the stream carries {kind}: {kinds:?}"
        );
    }
    // Games and accounts, never an amount.
    for e in &streamed {
        let Json::Obj(fields) = e else {
            panic!("an event is an object")
        };
        let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert!(
            names == ["account", "game", "height", "is"]
                || names == ["account", "game", "height", "is", "to"],
            "{names:?}"
        );
    }
    let mut quotas = Quotas::new(Instant::now());
    let mut ask = |request: Json| {
        hub.answer(&request, &subscription(), &mut quotas, Instant::now())
            .unwrap()
    };
    // D-505 removed consensus presence/recent/glow UI leaves from Houses (served via streams/indexers).
    let presence = ask(Json::obj([
        ("t", Json::from("presence")),
        ("game", Json::Int(100)),
    ]));
    let present = presence.get("present").and_then(Json::as_arr).unwrap();
    assert!(present.is_empty());
    let account = ask(Json::obj([
        ("t", Json::from("houseAccount")),
        ("address", Json::from(hex(&id(&a).0))),
    ]));
    let day = account.get("day").unwrap();
    assert_eq!(
        day.get("staked").and_then(Json::as_str),
        Some((3 * MINE).to_string().as_str())
    );
    assert_eq!(
        parse_hex(account.get("dayKey").and_then(Json::as_str).unwrap()).unwrap(),
        mine_node::exec::day_key(&id(&a))
    );
    assert_eq!(account.get("hearthDue").and_then(Json::as_str), Some("0"));
    let glow = account.get("glow").and_then(Json::as_arr).unwrap();
    assert!(glow.is_empty(), "a received glow, not a given one");
    let inbox_b = ask(Json::obj([
        ("t", Json::from("houseAccount")),
        ("address", Json::from(hex(&id(&b).0))),
    ]));
    assert_eq!(
        inbox_b.get("glow").and_then(Json::as_arr).map(|g| g.len()),
        Some(0)
    );
    let house = ask(Json::obj([("t", Json::from("house"))]));
    assert_eq!(
        house
            .get("hearth")
            .and_then(|h| h.get("balance"))
            .and_then(Json::as_str),
        Some("0")
    );
    assert_eq!(
        parse_hex(house.get("hearthKey").and_then(Json::as_str).unwrap()).unwrap(),
        mine_node::exec::hearth_key()
    );
    assert_eq!(
        house.get("pools").and_then(Json::as_arr).map(|p| p.len()),
        Some(0)
    );
    let jackpot = ask(Json::obj([
        ("t", Json::from("jackpot")),
        ("game", Json::Int(100)),
    ]));
    assert_eq!(jackpot.get("pool"), Some(&Json::Null));
    assert_eq!(
        parse_hex(jackpot.get("key").and_then(Json::as_str).unwrap()).unwrap(),
        mine_node::exec::jackpot_key(roulette)
    );
}

#[test]
fn custody_rpc_submits_and_returns_a_proof_under_the_certified_root() {
    use mine_kernel::AccountId;
    use mine_kernel::custody::{Call as CustodyCall, Config, GenesisCustody, Policy, Quorum};
    use mine_node::custody_codec::read_custody;

    let local = local(4);
    let member = local.player_key(0);
    let genesis_config = Config {
        main: Quorum {
            signers: vec![AccountId(key_of(&member.public_key()))],
            threshold: 1,
        },
        policy: Policy::default(),
        salt: [1; 32],
    };
    let config = Config { salt: [2; 32], ..genesis_config.clone() };
    let address = config.address();
    let genesis = local.genesis().with_custody(GenesisCustody {
        investors: Some(genesis_config),
        ..GenesisCustody::default()
    });
    let mut light = Light::new(&genesis).unwrap();
    let signers = {
        let (output, shares) = local.deal();
        let ns = mine_node::types::consensus_namespace_for(&genesis.chain_id());
        shares
            .into_iter()
            .map(|(_, share)| {
                Scheme::signer(&ns, local.validator_set(), output.public().clone(), share).unwrap()
            })
            .collect::<Vec<_>>()
    };
    let chain = genesis.build().unwrap();
    let hub = Hub::new(chain.clone());
    let mut sim = Sim::on(local, chain);
    let txs = sim.sign(vec![(&member, Call::Kernel(TxBody::Custody(CustodyCall::Create(config.clone()))))]);
    let id = hex(txs[0].id().as_ref());
    let mut quotas = Quotas::new(Instant::now());
    let request = Json::obj([
        ("t", Json::from("custody-create")),
        ("tx", Json::from(hex(&txs[0].encode()))),
    ]);
    let response = hub.answer(&request, &subscription(), &mut quotas, Instant::now()).unwrap();
    assert_eq!(response.get("id").and_then(Json::as_str), Some(id.as_str()));
    let outcome = sim.block(200, txs);
    assert!(outcome.receipts[0].ok, "{:?}", outcome.receipts[0]);
    let block = sim.last.clone().unwrap();
    let certificate = certify(&signers, 3, &block);
    assert!(matches!(light.block(&block.encode(), Some(&certificate)), Ok(Seen::Final(_))));
    let published = Published {
        digest: block.digest(),
        certificate: Some(certificate),
        chain: Arc::new(sim.chain.clone()),
        outcome: Arc::new(outcome),
        block: Arc::new(block),
    };
    let message = mine_gateway::hub::block_message(&published, &Subscription::default());
    let event = &message.get("custody").and_then(Json::as_arr).unwrap()[0];
    assert_eq!(event.get("kind").and_then(Json::as_str), Some("created"));
    assert_eq!(event.get("tx").and_then(Json::as_str), Some(id.as_str()));
    hub.publish(published);
    let request = Json::obj([
        ("t", Json::from("custody")),
        ("address", Json::from(hex(&address.0))),
    ]);
    let response = hub.answer(&request, &subscription(), &mut quotas, Instant::now()).unwrap();
    let height = response.get("height").unwrap().as_int().unwrap() as u64;
    let bytes = |field| parse_hex(response.get(field).unwrap().as_str().unwrap()).unwrap();
    let leaf = bytes("leaf");
    light.read(height, &bytes("key"), Some(&leaf), &bytes("proof")).unwrap();
    assert_eq!(read_custody(&leaf).unwrap().config, config);
}

#[test]
fn admin_queue_read_proves_the_action_under_a_certified_root() {
    use mine_kernel::{ChainInput, GameId};
    use mine_node::admin::{Call as Admin, Proposal, Queue, ADMIN_DELAY_MS, LEAF_KEY};

    let mut w = world();
    let hub = Hub::new(w.sim.chain.clone());
    let proposal = Proposal {
        serial: 0,
        expires_ms: w.sim.time_ms + ADMIN_DELAY_MS,
        action: ChainInput::HouseGame { game: GameId(100), on: false },
        release: None,
        emergency_reason: Some("Pause new books while reviewing settlements".into()),
    };
    let id = proposal.id();
    let call = Call::Admin(Admin::Propose(Box::new(proposal.clone())));
    let member = w.sim.local.admin_key(0);
    let outsider = w.sim.local.validator_key(0);
    let outsider_tx = w.sim.sign(vec![(&outsider, call.clone())]).remove(0);
    assert_eq!(hub.accept(outsider_tx.encode(), Instant::now()), Err("admin/not-a-member"));
    let txs = w.sim.sign(vec![(&member, call)]);
    assert!(hub.accept(txs[0].encode(), Instant::now()).is_ok());
    let outcome = w.sim.block(200, txs);
    assert!(outcome.receipts[0].ok);
    let block = w.sim.last.clone().unwrap();
    let cert = certify(&w.signers, 3, &block);
    w.light.block(&block.encode(), Some(&cert)).unwrap();
    let published = Published {
        block: Arc::new(block.clone()),
        digest: block.digest(),
        certificate: Some(cert),
        chain: Arc::new(w.sim.chain.clone()),
        outcome: Arc::new(outcome),
    };
    let message = mine_gateway::hub::block_message(&published, &Subscription::default());
    let event = &message.get("admin").and_then(Json::as_arr).unwrap()[0];
    assert_eq!(event.get("kind").and_then(Json::as_str), Some("proposed"));
    hub.publish(published);

    let reply = hub.answer(
        &Json::obj([("t", Json::from("adminQueue"))]),
        &subscription(),
        &mut Quotas::new(Instant::now()),
        Instant::now(),
    ).unwrap();
    let bytes = |name| parse_hex(reply.get(name).unwrap().as_str().unwrap()).unwrap();
    let key = bytes("key");
    assert_eq!(key, LEAF_KEY);
    let leaf = bytes("leaf");
    w.light.read(block.height, &key, Some(&leaf), &bytes("proof")).unwrap();
    let queue = Queue::decode(&leaf).unwrap();
    assert_eq!(queue.threshold(), 3);
    assert_eq!(queue.entries()[&id].proposal.as_ref(), &proposal);
}
