//! Ridge's hands through the node (`docs/build/HOUSE-API.md`, "Hands"): a book opens a shooter's
//! hand; later books of the same account join it between rolls (`houseJoin`, call 23), each its
//! own kernel book with its own reservation, priced against a session key's day when it lands;
//! every roll of the hand is drawn once, under the hand, for every open round of it; a bonus bet
//! is refused once the hand has rolled, and a Pass Line on a point; odds go behind a joined Come;
//! a YES PRESSING that wins is pressed back up, to four times its first stake, with no MINE
//! taken; and the hand's leaf proves its rolls, its point and its story.

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::craps::{self, k, ODDS, PRESS, PRESS_MS, ROLL, SETTLE};
use mine_house::games::CRAPS;
use mine_house::state::HAND_IDLE_MS;
use mine_house::{Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    let mut sim = Sim::new(Local {
        validators: 4,
        players: 4,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    });
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn bets_of(bets: &[(u64, u128)]) -> Vec<Bet> {
    bets.iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect()
}

fn book(bets: &[(u64, u128)]) -> Call {
    Call::HouseBet(HouseBet {
        game: CRAPS,
        bets: bets_of(bets),
        hand: None,
    })
}

fn join(hand: u64, bets: &[(u64, u128)]) -> Call {
    Call::HouseBet(HouseBet {
        game: CRAPS,
        bets: bets_of(bets),
        hand: Some(hand),
    })
}

fn act(round: u64, step: u32, action: u8) -> Call {
    Call::HouseAct(HouseAct {
        round,
        step,
        action,
    })
}

fn send(sim: &mut Sim, key: &ed25519::PrivateKey, call: Call) -> String {
    let txs = sim.sign(vec![(key, call)]);
    let out = sim.block(200, txs);
    if out.receipts[0].ok {
        String::new()
    } else {
        out.receipts[0].why.clone()
    }
}

fn mine_of(sim: &Sim, who: &AccountId) -> u128 {
    sim.chain.kernel.accounts[who].mine
}

/// C credited step by step, as the kernel sums the steps.
fn credited(list: &[Bet], shown: &[u8]) -> (u128, u128) {
    const SCALE: u128 = mine_house::round::SCALE;
    let (mut whole, mut frac) = (0u128, 0u128);
    for n in 1..=shown.len() {
        let t = craps::replay(list, &shown[..n]).unwrap();
        let (w, f) = mine_house::round::cost_of(&t.charges).unwrap();
        frac += f;
        whole += w + frac / SCALE;
        frac %= SCALE;
    }
    (whole, frac)
}

/// Blocks until the hand waits for the player: no choice of it waiting for a seed, and each of
/// its open rounds waiting for a choice with a bet up. `None` once no round of it is open.
fn settle_down(sim: &mut Sim, hand: u64) -> Option<mine_house::Hand> {
    for _ in 0..40 {
        let h = sim.chain.houses.hand(hand).cloned()?;
        if h.rounds.is_empty() {
            return None;
        }
        for id in &h.rounds {
            let r = sim.chain.houses.round(*id).expect("a hand's round is open");
            assert_ne!(
                r.stage,
                Stage::Broken,
                "round {id}: the kernel refused nothing of it"
            );
        }
        let ready = h.pending.is_none()
            && h.rounds.iter().all(|id| {
                sim.chain.houses.round(*id).is_some_and(|r| {
                    matches!(r.stage, Stage::Choose { .. })
                        && !craps::replay(&r.bets, &r.shown).unwrap().done()
                })
            });
        if ready {
            return Some(h);
        }
        sim.block(200, vec![]);
    }
    panic!("the hand neither waited for the player nor ended");
}

/// What the hand's leaf proves, decoded.
fn proven_hand(sim: &Sim, key: Vec<u8>) -> mine_house::Hand {
    let key = mine_node::exec::house_key(&key);
    let (leaf, proof) = sim.chain.prove(&key);
    proof
        .verify(&sim.chain.root(), &key, leaf.as_deref())
        .expect("the hand's leaf proves against the block root");
    mine_house::state::decode_hand(&leaf.expect("the hand's leaf exists")).unwrap()
}

#[test]
fn books_join_a_hand_between_rolls_and_every_round_of_it_takes_the_same_rolls() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let stranger = sim.local.player_key(1);
    let who = account(&player);
    let lead = [(k::PASS, 10 * MINE), (k::BEACONS, MINE)];
    let extra = [
        (k::COME, 2 * MINE),
        (k::YES + 2, MINE), // YES 6
        (k::FIELD, MINE),
        (k::PRESSING + 3, MINE), // YES 8 PRESSING
        (k::HARD + 2, MINE),     // Hard 8
    ];
    let (mut joins, mut joined_odds, mut checked_refusals, mut same_block) = (0, 0, false, false);
    let mut hands_played = 0;
    for _ in 0..8 {
        let start = mine_of(&sim, &who);
        // A book and a join of the hand it opens in one block: the hand is not open yet.
        let hid = sim.chain.kernel.house.next_round;
        let txs = sim.sign(vec![
            (&player, book(&lead)),
            (&player, join(hid, &[(k::FIELD, MINE)])),
        ]);
        let out = sim.block(200, txs);
        assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
        assert_eq!(out.receipts[1].why, "house/no-such-hand");
        assert_eq!(sim.chain.kernel.house.next_round, hid + 1);
        let h = sim
            .chain
            .houses
            .hand(hid)
            .expect("a book opens a hand")
            .clone();
        assert_eq!(
            (h.account, h.game, h.rounds.clone()),
            (who, CRAPS, vec![hid])
        );
        assert_eq!(h.began_height, sim.chain.head.height);
        let mut lists: Vec<(u64, Vec<Bet>)> = vec![(hid, bets_of(&lead))];
        let mut round_stakes = std::collections::BTreeMap::from([(hid, 11 * MINE)]);
        let mut staked = 11 * MINE;
        let mut joined_here = 0;
        while let Some(h) = settle_down(&mut sim, hid) {
            // Every open round of the hand has shown exactly the hand's rolls, and the kernel
            // has credited exactly the C of what each had at risk on them.
            for id in &h.rounds {
                let r = sim.chain.houses.round(*id).unwrap().clone();
                assert_eq!(r.hand, Some(hid));
                assert_eq!(
                    craps::rolls_of(&r.shown),
                    craps::rolls_of(&h.events),
                    "round {id}"
                );
                let kr = sim.chain.kernel.house_rounds[id];
                assert_eq!(
                    (kr.cost, kr.cost_frac),
                    credited(&r.bets, &r.shown),
                    "round {id}"
                );
                assert_eq!(kr.hand, (*id != hid).then_some(hid));
            }
            let proven = proven_hand(&sim, mine_house::state::hand_key(hid));
            assert_eq!(proven, h);
            let story = craps::story(&craps::rolls_of(&h.events));
            assert!(!story.seven_out);
            // The page's view of the hand: its story from proven bytes.
            let view = mine_house::view::hand(&proven);
            let s = view.get("story").unwrap();
            assert_eq!(
                s.get("rolls").unwrap().as_arr().unwrap().len(),
                h.events.len()
            );
            assert_eq!(
                s.get("puck").and_then(|p| p.as_int()),
                story.puck.map(i64::from)
            );
            // Odds behind any contract that has its point, the joined Come's among them.
            let odds = h.rounds.iter().find_map(|id| {
                let r = sim.chain.houses.round(*id).unwrap();
                let t = craps::replay(&r.bets, &r.shown).unwrap();
                (0..r.bets.len() as u8)
                    .find(|i| t.allows(ODDS + i).is_ok())
                    .map(|i| (*id, r.step, i, r.bets[usize::from(i)].amount))
            });
            if let Some((id, step, i, amount)) = odds {
                let before = mine_of(&sim, &who);
                assert_eq!(send(&mut sim, &player, act(id, step, ODDS + i)), "");
                assert_eq!(mine_of(&sim, &who), before - amount, "the odds are locked");
                *round_stakes.entry(id).or_default() += amount;
                staked += amount;
                if id != hid {
                    joined_odds += 1;
                }
                continue;
            }
            // Between rolls with the puck on: books join the hand.
            if story.puck.is_some() && joined_here < 2 {
                if !checked_refusals {
                    assert_eq!(
                        send(&mut sim, &player, join(hid, &[(k::BEACONS, MINE)])),
                        "house/bonus-locked",
                        "a bonus bet only before the hand's first roll"
                    );
                    assert_eq!(
                        send(&mut sim, &player, join(hid, &[(k::PASS, MINE)])),
                        "house/not-now",
                        "no Pass Line on a point"
                    );
                    assert_eq!(
                        send(&mut sim, &stranger, join(hid, &[(k::FIELD, MINE)])),
                        "house/not-your-hand"
                    );
                    assert_eq!(
                        send(&mut sim, &player, join(hid + 999, &[(k::FIELD, MINE)])),
                        "house/no-such-hand"
                    );
                    checked_refusals = true;
                    continue;
                }
                let before = mine_of(&sim, &who);
                let call = join(hid, &extra);
                if !same_block {
                    // A book joining and a roll in one block: the roll waits for the next.
                    let r = sim.chain.houses.round(hid).unwrap().clone();
                    let txs = sim.sign(vec![(&player, call), (&player, act(hid, r.step, ROLL))]);
                    let out = sim.block(200, txs);
                    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
                    assert_eq!(out.receipts[1].why, "house/not-now");
                    same_block = true;
                } else {
                    assert_eq!(send(&mut sim, &player, call), "");
                }
                let id = sim.chain.kernel.house.next_round - 1;
                let kr = sim.chain.kernel.house_rounds[&id];
                let stake: u128 = extra.iter().map(|b| b.1).sum();
                assert_eq!(kr.stake, stake);
                assert_eq!(kr.most_stake, stake + 2 * MINE, "1x odds on the Come");
                assert_eq!(kr.hand, Some(hid));
                assert!(!kr.decided, "nothing of it is drawn yet");
                assert_eq!(
                    kr.max_profit,
                    mine_house::games::game(CRAPS)
                        .unwrap()
                        .worst(&bets_of(&extra))
                        .unwrap()
                        .max_profit
                );
                assert_eq!(mine_of(&sim, &who), before - stake);
                let r = sim.chain.houses.round(id).unwrap();
                assert_eq!(r.shown.first(), Some(&craps::JOIN));
                assert!(sim.chain.houses.hand(hid).unwrap().rounds.contains(&id));
                lists.push((id, bets_of(&extra)));
                round_stakes.insert(id, stake);
                staked += stake;
                joined_here += 1;
                joins += 1;
                continue;
            }
            // Roll the hand from any of its rounds: the newest joined one if there is one.
            let id = *h.rounds.last().unwrap();
            let r = sim.chain.houses.round(id).unwrap().clone();
            assert_eq!(send(&mut sim, &player, act(id, r.step, ROLL)), "");
            assert!(sim.chain.houses.hand(hid).unwrap().pending.is_some());
            // Every other round of the hand rolls with it, at once.
            for other in &h.rounds {
                let o = sim.chain.houses.round(*other).unwrap();
                assert!(
                    matches!(o.stage, Stage::Seed { .. }),
                    "round {other} rolls too"
                );
            }
        }
        // Every round of the hand settled by the rules, its record replaying its returns.
        for _ in 0..10 {
            sim.block(200, vec![]);
        }
        let records = sim.chain.houses.settled_records(&who).to_vec();
        let mut returned = 0u128;
        for (id, list) in &lists {
            assert!(!sim.chain.kernel.house_rounds.contains_key(id));
            let rec = records.iter().find(|x| x.id == *id).expect("its record");
            assert_eq!(rec.outcome.last(), Some(&SETTLE));
            let t = craps::replay(list, &rec.outcome[..rec.outcome.len() - 1]).unwrap();
            assert_eq!(rec.returns, t.returns().unwrap());
            let c = credited(list, &t.events).0;
            let r_stake = round_stakes[id];
            let eff_c = c.min(mine_kernel::num::part(r_stake, 99));
            assert!(
                rec.edge == eff_c || (eff_c == c && rec.edge == c + 1),
                "EDGE {} for {eff_c}",
                rec.edge
            );
            returned += rec.returns.iter().sum::<u128>();
        }
        assert_eq!(
            mine_of(&sim, &who),
            start - staked + returned,
            "the balance moves by every book's net"
        );
        // The hand ended at its seven-out: its leaf says so, and a book can no longer join it.
        let h = sim.chain.houses.hand(hid).cloned().expect("kept a while");
        assert!(h.over && h.rounds.is_empty());
        assert!(craps::story(&craps::rolls_of(&h.events)).seven_out);
        assert_eq!(
            send(&mut sim, &player, join(hid, &[(k::FIELD, MINE)])),
            "house/hand-over"
        );
        hands_played += 1;
        if joins >= 3 && joined_odds > 0 {
            // After a while with no round, the hand finishes via HouseEvent::HandFinished and
            // leaves no per-account last_hand consensus leaf (D-505).
            sim.block(HAND_IDLE_MS + 1, vec![]);
            let mut finished = sim.chain.houses.events.clone();
            if sim.chain.houses.hand(hid).is_some() {
                sim.block(200, vec![]);
                finished.extend(sim.chain.houses.events.iter().cloned());
            }
            assert!(sim.chain.houses.hand(hid).is_none());
            assert!(sim.chain.houses.last_hand(&who).is_none());
            assert!(sim
                .chain
                .prove(&mine_node::exec::house_key(
                    &mine_house::state::last_hand_key(&who)
                ))
                .0
                .is_none());
            assert!(finished.iter().any(|e| matches!(
                e,
                mine_house::HouseEvent::HandFinished { hand, events, .. }
                    if *hand == hid && *events == h.events
            )));
            break;
        }
    }
    assert!(hands_played > 0 && joins >= 3, "joins {joins}");
    assert!(joined_odds > 0, "odds behind a joined contract");
    assert!(checked_refusals && same_block);
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_yes_pressing_is_pressed_to_four_times_its_stake_with_no_mine_taken() {
    let mut sim = sim();
    let player = sim.local.player_key(2);
    let who = account(&player);
    let kind = k::PRESSING + 2; // YES 6 PRESSING
    let stake = 6 * MINE;
    let list = [Bet {
        kind,
        amount: stake,
    }];
    let (mut pressed, mut capped, mut let_go) = (0, false, false);
    for _ in 0..60 {
        let start = mine_of(&sim, &who);
        assert_eq!(send(&mut sim, &player, book(&[(kind, stake)])), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let kr = sim.chain.kernel.house_rounds[&id];
        assert_eq!((kr.stake, kr.most_stake), (stake, stake));
        assert_eq!(kr.max_profit, craps::press_chain(6, stake).unwrap());
        let mut presses_here = 0;
        loop {
            sim.block(200, vec![]);
            let Some(r) = sim.chain.houses.round(id).cloned() else {
                break;
            };
            if !matches!(r.stage, Stage::Choose { .. }) {
                continue;
            }
            let t = craps::replay(&list, &r.shown).unwrap();
            let kr = sim.chain.kernel.house_rounds[&id];
            assert_eq!((kr.cost, kr.cost_frac), credited(&list, &r.shown));
            if t.pressable() {
                // Won: it waits for a press rather than settling in the next block.
                let Stage::Choose { deadline_ms } = r.stage else {
                    unreachable!()
                };
                assert!(
                    deadline_ms != u64::MAX
                        && deadline_ms + 1_000 >= sim.chain.head.time_ms + PRESS_MS,
                    "a won YES PRESSING waits about {PRESS_MS} ms for its press"
                );
                if !let_go && pressed > 0 {
                    // Not pressed: it settles once its time is up, paid its win.
                    for _ in 0..(PRESS_MS / 200 + 4) {
                        sim.block(200, vec![]);
                    }
                    assert!(sim.chain.houses.round(id).is_none());
                    let rec = &sim.chain.houses.settled_records(&who)[0];
                    assert_eq!(rec.id, id);
                    assert_eq!(rec.returns, vec![t.lamps[0].back]);
                    let_go = true;
                    break;
                }
                let before = mine_of(&sim, &who);
                assert_eq!(send(&mut sim, &player, act(id, r.step, PRESS)), "");
                assert_eq!(mine_of(&sim, &who), before, "a press takes no MINE");
                assert_eq!(sim.chain.kernel.house_rounds[&id].stake, stake);
                presses_here += 1;
                pressed += 1;
                continue;
            }
            if t.done() {
                continue;
            }
            if t.lamps[0].presses > 0 && t.lamps[0].stake == 4 * stake {
                capped = true;
            }
            assert_eq!(send(&mut sim, &player, act(id, r.step, ROLL)), "");
        }
        let rec = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(rec.id, id);
        let t = craps::replay(&list, &rec.outcome[..rec.outcome.len() - 1]).unwrap();
        assert_eq!(rec.returns, t.returns().unwrap());
        assert_eq!(t.lamps[0].presses, presses_here);
        assert!(rec.returns[0] <= stake + craps::press_chain(6, stake).unwrap());
        assert_eq!(mine_of(&sim, &who), start - stake + rec.returns[0]);
        if capped && let_go {
            assert_eq!(sim.chain.kernel.house.open_profit, 0);
            return;
        }
    }
    panic!("pressed {pressed}, capped {capped}, let go {let_go}");
}

#[test]
fn a_session_key_pays_for_the_books_it_joins_and_presses_only_its_own() {
    use mine_kernel::{keys::PLAY, Authority, KeyGrant, TxBody};
    use mine_node::types::Tx;
    let mut sim = sim();
    let owner = sim.local.player_key(3);
    let who = account(&owner);
    let session = ed25519::PrivateKey::from_seed(7_007);
    let skey = AccountId(key_of(&session.public_key()));
    let height = sim.chain.head.height;
    let grant = Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: skey,
            scope: PLAY,
            limit: 100 * MINE,
            tips: 0,
            expires: height + 5_000,
        },
    });
    let txs = sim.sign(vec![(&owner, grant)]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let by_key = |sim: &mut Sim, call: Call, counted: bool| {
        let nonce = if counted {
            sim.chain.next_nonce(&who.0, Some(&skey.0), &call)
        } else {
            0
        };
        let tx = if call.requires_until() {
            let until = sim
                .chain
                .head
                .height
                .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
            Tx::sign_for_until(
                &sim.chain.config.chain_id,
                who.0,
                &session,
                nonce,
                until,
                call,
            )
        } else {
            Tx::sign_for(&sim.chain.config.chain_id, who.0, &session, nonce, call)
        };
        let out = sim.block(200, vec![tx]);
        (out.receipts[0].ok, out.receipts[0].why.clone())
    };
    let spent = |sim: &Sim| {
        sim.chain
            .kernel
            .keys
            .get(&who)
            .and_then(|ring| ring.get(&skey))
            .map(|k| k.spent)
            .unwrap()
    };
    let mut pressed_own = false;
    for _ in 0..30 {
        // The owner opens a hand; the key joins it with a Come and a YES PRESSING.
        assert_eq!(
            send(
                &mut sim,
                &owner,
                book(&[(k::DONT_PASS, MINE), (k::CAIRN, MINE)])
            ),
            ""
        );
        let hid = sim.chain.kernel.house.next_round - 1;
        let Some(_) = settle_down(&mut sim, hid) else {
            continue;
        };
        let before = spent(&sim);
        // The book counts its stake and feed now; the Come's odds count if the key raises them.
        let joined = [(k::COME, 2 * MINE), (k::PRESSING + 2, MINE)];
        let (ok, why) = by_key(&mut sim, join(hid, &joined), true);
        assert!(ok, "{why}");
        let id = sim.chain.kernel.house.next_round - 1;
        assert_eq!(
            spent(&sim),
            before + 3 * MINE,
            "the books' stake, counted at once; odds count at the raise"
        );
        // Past the key's limit, a join is refused by the kernel.
        let (ok, why) = by_key(&mut sim, join(hid, &[(k::FIELD, 150 * MINE)]), true);
        assert!(!ok, "a join counts against the key's limit");
        assert_eq!(why, "kernel/OverLimit");
        // A PRESS on the owner's book by the key is refused; on its own book it may.
        let mut seen_own = false;
        while let Some(h) = settle_down(&mut sim, hid) {
            let _ = h;
            if let Some(r) = sim.chain.houses.round(id).cloned() {
                let t = craps::replay(&r.bets, &r.shown).unwrap();
                if t.allows(PRESS + 1).is_ok() {
                    let (ok, why) = by_key(&mut sim, act(id, r.step, PRESS + 1), false);
                    assert!(ok, "{why}");
                    seen_own = true;
                    continue;
                }
            }
            let r = sim
                .chain
                .houses
                .round(hid)
                .cloned()
                .or_else(|| sim.chain.houses.round(id).cloned());
            let Some(r) = r else { break };
            let (ok, why) = by_key(&mut sim, act(r.id, r.step, ROLL), false);
            assert!(ok, "{why}");
        }
        for _ in 0..(PRESS_MS / 200 + 6) {
            sim.block(200, vec![]);
        }
        if seen_own {
            pressed_own = true;
            break;
        }
    }
    assert!(pressed_own, "the key pressed its own YES PRESSING");
    // The owner's YES PRESSING: the key may not press it.
    for _ in 0..40 {
        assert_eq!(send(&mut sim, &owner, book(&[(k::PRESSING + 2, MINE)])), "");
        let id = sim.chain.kernel.house.next_round - 1;
        loop {
            sim.block(200, vec![]);
            let Some(r) = sim.chain.houses.round(id).cloned() else {
                break;
            };
            if !matches!(r.stage, Stage::Choose { .. }) {
                continue;
            }
            let t = craps::replay(&r.bets, &r.shown).unwrap();
            if t.pressable() {
                let (ok, why) = by_key(&mut sim, act(id, r.step, PRESS), false);
                assert!(!ok);
                assert_eq!(why, "house/not-your-key");
                assert_eq!(
                    send(&mut sim, &owner, act(id, r.step, PRESS)),
                    "",
                    "the owner may"
                );
                return;
            }
            if t.done() {
                continue;
            }
            assert_eq!(send(&mut sim, &owner, act(id, r.step, ROLL)), "");
        }
    }
    panic!("no owner's YES PRESSING won in forty books");
}

#[test]
fn an_unrolled_joined_book_goes_back_whole_and_the_hand_rolls_on() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    for _ in 0..30 {
        assert_eq!(
            send(
                &mut sim,
                &player,
                book(&[(k::DONT_PASS, MINE), (k::BEACONS, MINE)])
            ),
            ""
        );
        let hid = sim.chain.kernel.house.next_round - 1;
        if settle_down(&mut sim, hid).is_none() {
            continue;
        }
        let before = mine_of(&sim, &who);
        assert_eq!(
            send(&mut sim, &player, join(hid, &[(k::NO + 2, 5 * MINE)])),
            ""
        );
        let id = sim.chain.kernel.house.next_round - 1;
        assert_eq!(mine_of(&sim, &who), before - 5 * MINE);
        // A gap: the joined book, with nothing of it drawn, goes back whole; the first book of
        // the hand, decided, stays.
        let gap = sim.chain.kernel.params.gap_ms;
        sim.block(gap + 1, vec![]);
        sim.block(200, vec![]);
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        assert!(sim.chain.houses.round(id).is_none());
        assert_eq!(mine_of(&sim, &who), before, "returned whole");
        assert!(sim.chain.kernel.house_rounds[&hid].decided);
        let h = sim.chain.houses.hand(hid).unwrap().clone();
        assert_eq!(h.rounds, vec![hid]);
        // The hand rolls on with its first book alone, and takes a join again.
        let h = settle_down(&mut sim, hid).expect("the hand goes on");
        let r = sim.chain.houses.round(hid).unwrap().clone();
        assert_eq!(send(&mut sim, &player, act(hid, r.step, ROLL)), "");
        if settle_down(&mut sim, hid).is_some() {
            let n = sim.chain.houses.hand(hid).unwrap().events.len();
            assert_eq!(n, h.events.len() + 1);
            assert_eq!(send(&mut sim, &player, join(hid, &[(k::FIELD, MINE)])), "");
        }
        return;
    }
    panic!("no hand reached a second roll");
}

#[test]
fn a_hand_whose_books_all_settled_before_a_seven_out_takes_a_join_for_a_while() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    for _ in 0..40 {
        // A YES 6 alone: decided by a 6 or a 7, the round settles; unless that was a seven-out
        // the hand stays open, with no round, for HAND_IDLE_MS.
        assert_eq!(send(&mut sim, &player, book(&[(k::YES + 2, MINE)])), "");
        let hid = sim.chain.kernel.house.next_round - 1;
        while settle_down(&mut sim, hid).is_some() {
            let r = sim.chain.houses.round(hid).unwrap().clone();
            assert_eq!(send(&mut sim, &player, act(hid, r.step, ROLL)), "");
        }
        for _ in 0..3 {
            sim.block(200, vec![]);
        }
        let Some(h) = sim.chain.houses.hand(hid).cloned() else {
            panic!("a hand stays a while after its last round");
        };
        assert!(h.rounds.is_empty() && h.until_ms.is_some());
        if h.over {
            continue;
        }
        let puck = craps::story(&craps::rolls_of(&h.events)).puck;
        assert_eq!(send(&mut sim, &player, join(hid, &[(k::FIELD, MINE)])), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let h = sim.chain.houses.hand(hid).unwrap().clone();
        assert_eq!((h.rounds.clone(), h.until_ms), (vec![id], None));
        let r = sim.chain.houses.round(id).unwrap().clone();
        let t = craps::replay(&r.bets, &r.shown).unwrap();
        assert_eq!(t.puck, puck, "the hand's puck stands");
        assert_eq!(send(&mut sim, &player, act(id, r.step, ROLL)), "");
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        let h = sim.chain.houses.hand(hid).unwrap();
        assert_eq!(h.events.len(), r.shown.len() - 2 + 1, "the hand rolled on");
        // And a hand left alone with no round is dropped, then is the account's last hand.
        for _ in 0..20 {
            if sim.chain.houses.hand(hid).unwrap().rounds.is_empty() {
                break;
            }
            sim.block(200, vec![]);
        }
        assert!(
            sim.chain.houses.hand(hid).unwrap().rounds.is_empty(),
            "the Field settled"
        );
        sim.block(HAND_IDLE_MS + 1, vec![]);
        let mut finished = sim.chain.houses.events.clone();
        if sim.chain.houses.hand(hid).is_some() {
            sim.block(200, vec![]);
            finished.extend(sim.chain.houses.events.iter().cloned());
        }
        assert!(sim.chain.houses.hand(hid).is_none());
        assert!(sim.chain.houses.last_hand(&account(&player)).is_none());
        assert!(finished.iter().any(|e| matches!(
            e,
            mine_house::HouseEvent::HandFinished { hand, over: false, .. } if *hand == hid
        )));
        return;
    }
    panic!("every hand sevened out");
}

#[test]
fn a_snapshot_keeps_a_hand_its_joined_round_a_roll_in_flight_and_the_last_hand() {
    let mut sim = sim();
    let player = sim.local.player_key(2);
    let who = account(&player);
    // A finished hand first: a YES 6 alone, left until its hand finishes via event stream (D-505
    // removed per-account last_hand UI leaf).
    assert_eq!(send(&mut sim, &player, book(&[(k::YES + 2, MINE)])), "");
    let first = sim.chain.kernel.house.next_round - 1;
    while settle_down(&mut sim, first).is_some() {
        let r = sim.chain.houses.round(first).unwrap().clone();
        assert_eq!(send(&mut sim, &player, act(first, r.step, ROLL)), "");
    }
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    sim.block(HAND_IDLE_MS + 1, vec![]);
    let mut finished = sim.chain.houses.events.clone();
    if sim.chain.houses.hand(first).is_some() {
        sim.block(200, vec![]);
        finished.extend(sim.chain.houses.events.iter().cloned());
    }
    assert!(sim.chain.houses.hand(first).is_none());
    assert!(sim.chain.houses.last_hand(&who).is_none());
    assert!(finished.iter().any(|e| matches!(
        e,
        mine_house::HouseEvent::HandFinished { hand, .. } if *hand == first
    )));
    // Then a hand with a joined round and a roll waiting for its seed.
    for _ in 0..20 {
        assert_eq!(
            send(
                &mut sim,
                &player,
                book(&[(k::DONT_PASS, MINE), (k::BEACONS, MINE)])
            ),
            ""
        );
        let hid = sim.chain.kernel.house.next_round - 1;
        if settle_down(&mut sim, hid).is_none() {
            continue;
        }
        assert_eq!(
            send(
                &mut sim,
                &player,
                join(hid, &[(k::COME, MINE), (k::PRESSING, MINE)])
            ),
            ""
        );
        let id = sim.chain.kernel.house.next_round - 1;
        settle_down(&mut sim, hid).expect("the hand waits");
        let r = sim.chain.houses.round(id).unwrap().clone();
        assert_eq!(send(&mut sim, &player, act(id, r.step, ROLL)), "");
        let h = sim.chain.houses.hand(hid).unwrap().clone();
        assert!(h.pending.is_some(), "a roll in flight");
        let back = sim
            .chain
            .restore(&sim.chain.state_bytes())
            .expect("restores");
        assert_eq!(back.root(), sim.chain.root());
        assert_eq!(back.houses.hand(hid), Some(&h));
        assert_eq!(back.houses.round(id), sim.chain.houses.round(id));
        assert_eq!(back.houses.round(hid), sim.chain.houses.round(hid));
        assert_eq!(
            back.houses.last_hand(&who),
            sim.chain.houses.last_hand(&who)
        );
        assert_eq!(back.kernel.house_rounds[&id].hand, Some(hid));
        // Every leaf of the hand decodes to what it encodes.
        let leaf = mine_house::state::encode_hand(&h);
        assert_eq!(mine_house::state::decode_hand(&leaf), Some(h));
        let r = sim.chain.houses.round(id).unwrap().clone();
        assert_eq!(
            mine_house::state::decode_round(&mine_house::state::encode_round(&r)),
            Some(r)
        );
        return;
    }
    panic!("no hand reached a second roll");
}
