//! Evermore, the Adit's Crash (game 103), through the node: a shared ladder. Books join one round
//! in its window, as one exposure the kernel works out from what each returns at every end of the
//! stair and at intermediate exits. The ladder climbs one tread a block, from the previous view's
//! seed. Manual, automatic and fall stakes resolve independently, and the kernel settles a book
//! once every stake in it is decided.

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::evermore::{self, STEP_OFF, TOP};
use mine_house::games::{EVERMORE, VANE};
use mine_house::rules::ladder_read;
use mine_house::{Bet, Game, HouseAct, HouseBet, Joining, LadderCycle};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    kstate::KernelBytes,
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

fn local() -> Local {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    Local {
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
    }
}

fn sim() -> Sim {
    let mut sim = Sim::new(local());
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn book(tread: u32, amount: u128) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game: EVERMORE,
        bets: vec![Bet {
            kind: u64::from(tread),
            amount,
        }],
    })
}

fn step_off(round: u64) -> Call {
    Call::HouseAct(HouseAct {
        round,
        step: 0,
        action: STEP_OFF,
    })
}

/// What `amount` returns stepping off at `tread`.
fn at(amount: u128, tread: u32) -> u128 {
    amount * u128::from(evermore::worth(tread).unwrap()) / 100
}

fn finish_stair(sim: &mut Sim, id: u64) -> u64 {
    for _ in 0..(TOP + 100) {
        sim.block(200, vec![]);
        if sim
            .chain
            .houses
            .shared(id)
            .is_some_and(|s| matches!(s.stage, Joining::Ended { .. }))
        {
            return sim.time_ms;
        }
    }
    panic!("stair {id} did not end within its window and top tread");
}

struct Seat {
    key: ed25519::PrivateKey,
    who: AccountId,
    tread: u32,
    stake: u128,
    id: u64,
    before: u128,
    /// The tread a step-off by hand is sent at, if it is.
    off_at: Option<u32>,
    /// The tread the stair stood on in the block the step-off landed in.
    landed_at: Option<u32>,
}

#[test]
fn a_ladder_round_climbs_a_tread_a_block_and_every_book_leaves_by_its_rule() {
    let mut sim = sim();
    let (mut falls, mut auto, mut by_hand, mut tops) = (0, 0, 0, 0);
    for round in 0..14u32 {
        let mut seats: Vec<Seat> = (0..3)
            .map(|i| {
                let key = sim.local.player_key(i);
                let who = account(&key);
                Seat {
                    key,
                    who,
                    // An automatic step-off at tread 6; two by hand (they name the top).
                    tread: if i == 0 { 6 } else { TOP },
                    stake: MINE * (i as u128 + 1),
                    id: 0,
                    before: 0,
                    off_at: (i == 1).then_some(2 + round % 5),
                    landed_at: None,
                }
            })
            .collect();
        // All three books in one block: one shared round, numbered by its first book.
        for s in seats.iter_mut() {
            s.before = sim.chain.kernel.accounts[&s.who].mine;
        }
        let txs = sim.sign(
            seats
                .iter()
                .map(|s| {
                    (
                        &s.key,
                        book(
                            if s.tread == TOP {
                                evermore::MANUAL as u32
                            } else {
                                s.tread
                            },
                            s.stake,
                        ),
                    )
                })
                .collect(),
        );
        let out = sim.block(200, txs);
        assert!(out.receipts.iter().all(|r| r.ok), "{:?}", out.receipts);
        let first = sim.chain.kernel.house.next_round - 3;
        for (i, s) in seats.iter_mut().enumerate() {
            s.id = first + i as u64;
            let kr = sim.chain.kernel.house_rounds[&s.id];
            assert_eq!(kr.shared, Some(first));
            // C is 3% of the stake, credited at acceptance, whatever the step-off.
            assert_eq!((kr.cost, kr.cost_frac), (s.stake * 3 / 100, 0));
            assert_eq!(kr.max_profit, at(s.stake, s.tread) - s.stake);
        }
        // One exposure: every book's best together, the stair at its top.
        let sh = sim.chain.kernel.house_shared[&first].clone();
        let best: u128 = seats.iter().map(|s| at(s.stake, s.tread) - s.stake).sum();
        assert_eq!(sh.exposure, best);
        assert_eq!(sh.returns.len(), TOP as usize * 2 + 1);
        // A step-off before the climb counts for nothing.
        let early = sim.sign(vec![(&seats[1].key, step_off(seats[1].id))]);
        assert_eq!(sim.block(200, early).receipts[0].why, "house/not-now");
        // Someone else's book is not theirs to step off.
        let other = sim.sign(vec![(&seats[0].key, step_off(seats[1].id))]);
        assert_eq!(
            sim.block(200, other).receipts[0].why,
            "house/not-your-round"
        );

        // The climb: a tread a block once the window closes.
        let mut last = 0u32;
        let mut ended = None;
        let mut climbing = false;
        for _ in 0..(TOP + 40) {
            let pending: Vec<usize> = seats
                .iter()
                .enumerate()
                .filter(|(_, s)| s.off_at == Some(last) && s.landed_at.is_none())
                .map(|(i, _)| i)
                .collect();
            let txs = sim.sign(
                pending
                    .iter()
                    .map(|&i| {
                        let id = seats[i].id;
                        let step = sim.chain.houses.round(id).unwrap().step;
                        (
                            &seats[i].key,
                            Call::HouseAct(HouseAct {
                                round: id,
                                step,
                                action: STEP_OFF,
                            }),
                        )
                    })
                    .collect(),
            );
            let out = sim.block(200, txs);
            let sh = sim
                .chain
                .houses
                .shared(first)
                .cloned()
                .expect("an ended ladder stays to be seen");
            // Once it climbs, every block reveals the next tread: drawn from the seed of the
            // block before's own view, which the next block carries.
            if climbing {
                assert!(
                    sh.rung == last + 1 || matches!(sh.stage, Joining::Ended { .. }),
                    "one tread every block: {} after {last}",
                    sh.rung
                );
            }
            climbing |= matches!(sh.stage, Joining::Climb { .. });
            for (k, &i) in pending.iter().enumerate() {
                // It counts at the tread the stair stood on when it landed.
                if out.receipts[k].ok {
                    seats[i].landed_at = Some(sh.rung);
                }
            }
            last = sh.rung;
            if let Joining::Ended { .. } = sh.stage {
                ended = Some(sh.rung);
                break;
            }
        }
        let ended = ended.expect("the stair ends");
        sim.block(200, vec![]);
        // Every book settled; each by its rule.
        assert!(!sim.chain.kernel.house_shared.contains_key(&first));
        for s in &seats {
            assert!(!sim.chain.kernel.house_rounds.contains_key(&s.id));
            let record = sim.chain.houses.settled_records(&s.who)[0].clone();
            assert_eq!(record.id, s.id);
            let (fell, off) = ladder_read(&record.outcome).unwrap();
            let back = record.returns[0];
            let left = s.landed_at.map_or(s.tread, |l| l.min(s.tread));
            if left <= ended {
                // It left before the stair ended: the tread it left at, times the stake.
                assert_eq!(back, at(s.stake, left), "round {round}: tread {left}");
                assert_eq!(fell, None);
                if s.landed_at.is_some() && left < s.tread {
                    assert_eq!(off, Some(left));
                    by_hand += 1;
                } else if left == TOP {
                    tops += 1;
                } else {
                    auto += 1;
                }
            } else {
                assert_eq!(
                    back,
                    0,
                    "round {round}: it fell with the stair at {}",
                    ended + 1
                );
                assert_eq!(fell, Some(ended + 1));
                falls += 1;
            }
            assert_eq!(
                sim.chain.kernel.accounts[&s.who].mine,
                s.before - s.stake + back,
                "the balance moves by the net"
            );
        }
    }
    assert!(
        falls > 0 && auto > 0 && by_hand > 0,
        "falls {falls}, auto {auto}, by hand {by_hand}, tops {tops}"
    );
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn an_ended_ladder_is_seen_then_dropped_and_a_new_book_opens_a_new_round() {
    let mut sim = sim();
    let key = sim.local.player_key(3);
    let txs = sim.sign(vec![(&key, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let first = sim.chain.kernel.house.next_round - 1;
    // Its window, then the climb: the book leaves at tread 1 (×1.03) or falls there, and the
    // stair climbs on until it ends, with nobody on it.
    let mut seen = None;
    for _ in 0..(TOP + 40) {
        sim.block(200, vec![]);
        if let Some(sh) = sim.chain.houses.shared(first) {
            if let Joining::Ended { .. } = sh.stage {
                seen = Some(sh.rung);
                break;
            }
        }
    }
    seen.expect("it ends");
    // While it is being seen, a new book opens a new round.
    let txs = sim.sign(vec![(&key, book(3, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let second = sim.chain.kernel.house.next_round - 1;
    assert_ne!(second, first);
    assert_eq!(sim.chain.houses.round(second).unwrap().shared, Some(second));
    // A minute later the ended one is gone.
    for _ in 0..4 {
        sim.block(20_000, vec![]);
    }
    assert!(sim.chain.houses.shared(first).is_none());
}

/// The review's case: the first book of a new round is refused by the kernel (it stakes more
/// than its account holds), and two ordinary books follow it in the same block. The first book
/// the kernel accepts opens the round, under the refused book's number, and the other joins it;
/// a refused book no longer leaves the rest of its block without a round.
#[test]
fn a_refused_first_book_does_not_keep_the_rest_of_its_block_out_of_the_round() {
    let mut sim = sim();
    sim.block(200, vec![]);
    let (a, b, c) = (
        sim.local.player_key(0),
        sim.local.player_key(1),
        sim.local.player_key(2),
    );
    let held = sim.chain.kernel.accounts[&account(&a)].mine;
    let keep = 2 * MINE;
    if held > keep {
        let trim = sim.sign(vec![(
            &a,
            Call::Kernel(mine_kernel::TxBody::Transfer {
                to: account(&b),
                asset: mine_kernel::Asset::Mine,
                amount: held - keep,
                tag: 0,
            }),
        )]);
        assert!(sim.block(200, trim).receipts[0].ok);
    }
    let left = sim.chain.kernel.accounts[&account(&a)].mine;
    let txs = sim.sign(vec![
        (&a, book(1, left + MINE)),
        (&b, book(1, MINE)),
        (&c, book(2, MINE)),
    ]);
    let out = sim.block(200, txs);
    let why: Vec<&str> = out.receipts.iter().map(|r| r.why.as_str()).collect();
    assert!(!out.receipts[0].ok, "the first book is refused: {why:?}");
    assert_eq!(why[0], "kernel/Insufficient");
    assert!(
        out.receipts[1].ok && out.receipts[2].ok,
        "the others are taken: {why:?}"
    );
    assert_eq!(sim.chain.kernel.house_rounds.len(), 2);
    // One round holds both books, in the kernel and in the house layer.
    let rounds: Vec<_> = sim.chain.kernel.house_rounds.values().collect();
    let sid = rounds[0].shared.expect("a book of a shared round");
    assert_eq!(rounds[1].shared, Some(sid));
    assert_eq!(sim.chain.kernel.house_shared.get(&sid).unwrap().books, 2);
    assert_eq!(sim.chain.houses.shared(sid).unwrap().books.len(), 2);
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Open {
            until_ms: sim.time_ms + 5_000,
            shared: Some(sid),
        })
    );
    // The round climbs and settles both books as any round does.
    for _ in 0..(TOP + 40) {
        if sim.chain.kernel.house_rounds.is_empty() {
            break;
        }
        sim.block(200, vec![]);
    }
    assert!(
        sim.chain.kernel.house_rounds.is_empty(),
        "both books settled"
    );
}

#[test]
fn an_automatic_only_book_cannot_step_off_by_hand() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let who = account(&key);
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(&key, book(14, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim
            .chain
            .houses
            .shared(id)
            .is_some_and(|s| matches!(s.stage, Joining::Climb { .. }) && (1..14).contains(&s.rung))
        {
            let txs = sim.sign(vec![(&key, step_off(id))]);
            let out = sim.block(200, txs);
            assert_eq!(out.receipts[0].why, "house/not-now");
            assert!(sim.chain.houses.round(id).is_some());
            assert_eq!(sim.chain.kernel.accounts[&who].mine, before - MINE);
            return;
        }
    }
    panic!("the test stair never reached a tread before the automatic target");
}

#[test]
fn a_step_off_refused_in_the_window_cannot_be_replayed_during_the_climb() {
    for rejected_step in [0, 7] {
        let mut sim = sim();
        let key = sim.local.player_key(0);
        let txs = sim.sign(vec![(&key, book(evermore::MANUAL as u32, MINE))]);
        assert!(sim.block(200, txs).receipts[0].ok);
        let id = sim.chain.kernel.house.next_round - 1;
        let rejected = sim
            .sign(vec![(
                &key,
                Call::HouseAct(HouseAct {
                    round: id,
                    step: rejected_step,
                    action: STEP_OFF,
                }),
            )])
            .remove(0);
        assert_eq!(
            sim.block(200, vec![rejected.clone()]).receipts[0].why,
            "house/not-now"
        );
        assert_eq!(sim.chain.houses.round(id).unwrap().step, rejected_step + 1);
        assert_eq!(
            sim.block(200, vec![rejected.clone()]).receipts[0].why,
            "house/not-now"
        );
        assert_eq!(sim.chain.houses.round(id).unwrap().step, rejected_step + 1);
        let restored = mine_house::Houses::decode(&sim.chain.houses.encode()).unwrap();
        assert_eq!(restored.round(id).unwrap().step, rejected_step + 1);
        sim.chain.houses = restored;

        while !matches!(
            sim.chain.houses.cycle(EVERMORE),
            Some(LadderCycle::Climb { .. })
        ) {
            sim.block(200, vec![]);
        }
        sim.block(200, vec![]);
        assert!(
            sim.chain
                .houses
                .shared(id)
                .is_some_and(|round| round.rung > 0 && matches!(round.stage, Joining::Climb { .. })),
            "the fixture must survive its first tread"
        );
        assert!(
            sim.chain.kernel.house_rounds[&id].decided,
            "a refused action must not leave a drawn book refundable"
        );
        let before = &sim.chain.kernel;
        let inputs = mine_kernel::BlockInputs {
            height: before.height + 1,
            time_ms: before.time_ms + 200,
            beacon: None,
            seed: [0; 32],
            items: vec![mine_kernel::Item::Table(
                mine_kernel::TableInput::HouseReturn { round: id },
            )],
        };
        let (after, effects) = mine_kernel::apply(before, &inputs);
        mine_kernel::invariants::check_block(before, &after, &effects).unwrap();
        assert!(after.house_rounds[&id].decided);
        assert!(!effects
            .iter()
            .any(|effect| matches!(effect, mine_kernel::Effect::HouseReturned { round, .. } if *round == id)));
        let fresh = sim
            .sign(vec![(
                &key,
                Call::HouseAct(HouseAct {
                    round: id,
                    step: rejected_step + 1,
                    action: STEP_OFF,
                }),
            )])
            .remove(0);
        let out = sim.block(200, vec![rejected, fresh]);
        assert_eq!(out.receipts[0].why, "house/not-now");
        assert!(out.receipts[1].ok, "{:?}", out.receipts);
        assert!(sim.chain.houses.round(id).is_none());
    }
}

#[test]
fn a_quota_refused_step_off_cannot_be_replayed_during_the_climb() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let txs = sim.sign(vec![(&key, book(evermore::MANUAL as u32, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;

    let limit = sim.chain.config.node.play_per_account_per_block;
    let other = sim.local.player_key(1);
    let mut calls: Vec<_> = (0..limit)
        .map(|i| (&other, step_off(id + u64::from(i) + 100)))
        .collect();
    calls.push((
        &other,
        Call::HouseAct(HouseAct {
            round: id,
            step: 7,
            action: STEP_OFF,
        }),
    ));
    calls.extend((0..limit).map(|i| (&key, step_off(id + u64::from(i) + 100))));
    calls.push((&key, step_off(id)));
    let txs = sim.sign(calls);
    let rejected = txs.last().unwrap().clone();
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[limit as usize].why, "node/play-quota");
    assert_eq!(out.receipts.last().unwrap().why, "node/play-quota");
    assert_eq!(
        sim.chain.houses.round(id).unwrap().step,
        1,
        "the owner's choice was spent; the other account's was not"
    );
    let restored = mine_house::Houses::decode(&sim.chain.houses.encode()).unwrap();
    assert_eq!(restored.round(id).unwrap().step, 1);
    sim.chain.houses = restored;

    while !matches!(
        sim.chain.houses.cycle(EVERMORE),
        Some(LadderCycle::Climb { .. })
    ) {
        sim.block(200, vec![]);
    }
    sim.block(200, vec![]);
    assert!(sim
        .chain
        .houses
        .shared(id)
        .is_some_and(|round| round.rung > 0 && matches!(round.stage, Joining::Climb { .. })));
    let fresh = sim.sign(vec![(
        &key,
        Call::HouseAct(HouseAct {
            round: id,
            step: 1,
            action: STEP_OFF,
        }),
    )]);
    let out = sim.block(200, vec![rejected, fresh[0].clone()]);
    assert_eq!(out.receipts[0].why, "house/not-now");
    assert!(out.receipts[1].ok, "{:?}", out.receipts);
}

#[test]
fn a_manual_step_off_does_not_cancel_an_automatic_stake() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let who = account(&key);
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(
        &key,
        Call::HouseBet(HouseBet {
            hand: None,
            game: EVERMORE,
            bets: vec![
                Bet {
                    kind: evermore::MANUAL,
                    amount: MINE,
                },
                Bet {
                    kind: 14,
                    amount: 2 * MINE,
                },
            ],
        }),
    )]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim
            .chain
            .houses
            .shared(id)
            .is_some_and(|s| matches!(s.stage, Joining::Climb { .. }) && (1..13).contains(&s.rung))
        {
            break;
        }
    }
    let txs = sim.sign(vec![(&key, step_off(id))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let off = sim.chain.houses.shared(id).unwrap().rung;
    let round = sim
        .chain
        .houses
        .round(id)
        .expect("the automatic stake still rides");
    assert_eq!(ladder_read(&round.shown), Some((None, Some(off))));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before - 3 * MINE);
    let replay = sim.sign(vec![(&key, step_off(id))]);
    assert_eq!(sim.block(200, replay).receipts[0].why, "house/not-now");
    for _ in 0..(TOP + 2) {
        if sim.chain.houses.round(id).is_none() {
            break;
        }
        sim.block(200, vec![]);
    }
    let record = &sim.chain.houses.settled_records(&who)[0];
    assert_eq!(record.id, id);
    let (fell, recorded_off) = ladder_read(&record.outcome).unwrap();
    assert_eq!(recorded_off, Some(off));
    assert_eq!(record.returns[0], at(MINE, off));
    assert_eq!(
        record.returns[1],
        if fell.is_some_and(|f| f <= 14) {
            0
        } else {
            at(2 * MINE, 14)
        }
    );
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - 3 * MINE + record.returns.iter().sum::<u128>()
    );
}

#[test]
fn an_automatic_stake_can_finish_before_the_manual_stake() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let who = account(&key);
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(
        &key,
        Call::HouseBet(HouseBet {
            hand: None,
            game: EVERMORE,
            bets: vec![
                Bet {
                    kind: 1,
                    amount: 2 * MINE,
                },
                Bet {
                    kind: evermore::MANUAL,
                    amount: MINE,
                },
            ],
        }),
    )]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim.chain.houses.shared(id).is_some_and(|s| s.rung >= 1) {
            break;
        }
    }
    assert!(
        sim.chain.houses.round(id).is_some(),
        "the manual stake still rides"
    );
    let txs = sim.sign(vec![(&key, step_off(id))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let record = &sim.chain.houses.settled_records(&who)[0];
    let (_, off) = ladder_read(&record.outcome).unwrap();
    assert_eq!(
        record.returns,
        vec![at(2 * MINE, 1), at(MINE, off.unwrap())]
    );
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - 3 * MINE + record.returns.iter().sum::<u128>()
    );
}

#[test]
fn a_far_future_step_cannot_spend_the_whole_step_sequence() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let txs = sim.sign(vec![(
        &key,
        Call::HouseBet(HouseBet {
            hand: None,
            game: EVERMORE,
            bets: vec![Bet {
                kind: evermore::MANUAL,
                amount: MINE,
            }],
        }),
    )]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim
            .chain
            .houses
            .shared(id)
            .is_some_and(|s| matches!(s.stage, Joining::Climb { .. }) && s.rung >= 1)
        {
            break;
        }
    }
    let far = Call::HouseAct(HouseAct {
        round: id,
        step: u32::MAX,
        action: STEP_OFF,
    });
    let txs = sim.sign(vec![(&key, far)]);
    assert_eq!(
        sim.block(200, txs).receipts[0].why,
        "house/not-now",
        "the absurd step is refused"
    );
    let txs = sim.sign(vec![(&key, step_off(id))]);
    assert!(
        sim.block(200, txs).receipts[0].ok,
        "the manual stake can still step off"
    );
}

#[test]
fn the_next_window_is_measured_from_the_end_of_the_previous_stair() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let txs = sim.sign(vec![(&key, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let first = sim.chain.kernel.house.next_round - 1;
    let ended = finish_stair(&mut sim, first);
    let txs = sim.sign(vec![(&key, book(1, MINE))]);
    assert!(sim.block(2_000, txs).receipts[0].ok);
    let second = sim.chain.kernel.house.next_round - 1;
    assert_eq!(
        sim.chain.houses.shared(second).unwrap().stage,
        Joining::Open {
            until_ms: ended + 15_000
        },
        "the next window began when the preceding stair ended"
    );
}

#[test]
fn a_book_can_join_the_next_window_in_the_block_the_stair_ends() {
    let mut sim = sim();
    let first_key = sim.local.player_key(0);
    let next_key = sim.local.player_key(1);
    let txs = sim.sign(vec![(&first_key, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let first = sim.chain.kernel.house.next_round - 1;
    while !matches!(
        sim.chain.houses.cycle(EVERMORE),
        Some(LadderCycle::Climb { .. })
    ) {
        sim.block(200, vec![]);
    }
    let mut refused_after_settlement = false;
    for _ in 0..=TOP {
        let first_settled = sim.chain.houses.round(first).is_none();
        let txs = sim.sign(vec![(&next_key, book(1, MINE))]);
        let out = sim.block(200, txs);
        if out.receipts[0].ok {
            let next = sim.chain.kernel.house.next_round - 1;
            assert_ne!(next, first);
            assert!(matches!(
                sim.chain.houses.shared(first).unwrap().stage,
                Joining::Ended { .. }
            ));
            assert_eq!(
                sim.chain.houses.cycle(EVERMORE),
                Some(&LadderCycle::Open {
                    until_ms: sim.time_ms + 15_000,
                    shared: Some(next),
                })
            );
            assert!(
                refused_after_settlement,
                "a book settled while the previous stair was still climbing"
            );
            return;
        }
        assert_eq!(out.receipts[0].why, "house/not-now");
        refused_after_settlement |= first_settled;
    }
    panic!("stair {first} did not open the next window by its top tread");
}

#[test]
fn a_complete_cycle_opens_at_the_end_and_an_empty_window_waits_for_a_book() {
    let mut sim = sim();
    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Waiting)
    );
    let txs = sim.sign(vec![(&keys[0], book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let first = sim.chain.kernel.house.next_round - 1;
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Open {
            until_ms: sim.time_ms + 5_000,
            shared: Some(first)
        })
    );
    let ended = finish_stair(&mut sim, first);
    let deadline = ended + 15_000;
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Open {
            until_ms: deadline,
            shared: None
        })
    );
    let restored = mine_house::Houses::decode(&sim.chain.houses.encode()).unwrap();
    assert_eq!(restored.cycle(EVERMORE), sim.chain.houses.cycle(EVERMORE));
    let bets = [
        vec![Bet {
            kind: evermore::MANUAL,
            amount: MINE,
        }],
        vec![Bet {
            kind: 14,
            amount: MINE,
        }],
        vec![
            Bet {
                kind: evermore::MANUAL,
                amount: MINE,
            },
            Bet {
                kind: 14,
                amount: 2 * MINE,
            },
        ],
    ];
    let balances: Vec<_> = keys[..3]
        .iter()
        .map(|key| sim.chain.kernel.accounts[&account(key)].mine)
        .collect();
    let txs = sim.sign(
        (0..3)
            .map(|i| {
                (
                    &keys[i],
                    Call::HouseBet(HouseBet {
                        hand: None,
                        game: EVERMORE,
                        bets: bets[i].clone(),
                    }),
                )
            })
            .collect(),
    );
    let out = sim.block(200, txs);
    assert!(
        out.receipts.iter().all(|receipt| receipt.ok),
        "{:?}",
        out.receipts
    );
    let shared = sim.chain.kernel.house.next_round - 3;
    let ids = [shared, shared + 1, shared + 2];
    assert_eq!(
        sim.chain.houses.shared(shared).unwrap().stage,
        Joining::Open { until_ms: deadline }
    );
    assert_eq!(sim.chain.kernel.house_shared[&shared].books, 3);
    for id in ids {
        assert_eq!(sim.chain.houses.round(id).unwrap().shared, Some(shared));
    }
    while sim.time_ms + 200 < deadline {
        sim.block(200, vec![]);
        assert!(matches!(
            sim.chain.houses.shared(shared).unwrap().stage,
            Joining::Open { .. }
        ));
    }
    let txs = sim.sign(vec![(&keys[3], book(1, MINE))]);
    let close = sim.block(200, txs);
    assert_eq!(sim.time_ms, deadline);
    assert_eq!(close.receipts[0].why, "house/not-now");
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Climb { shared })
    );
    assert_eq!(sim.chain.houses.shared(shared).unwrap().rung, 0);
    let next_end = finish_stair(&mut sim, shared);
    for i in 0..3 {
        let who = account(&keys[i]);
        let record = sim
            .chain
            .houses
            .settled_records(&who)
            .iter()
            .find(|r| r.id == ids[i])
            .unwrap();
        assert_eq!(record.bets, bets[i]);
        assert_eq!(
            Some(record.returns.clone()),
            evermore::Evermore.settle(&bets[i], &record.outcome)
        );
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            balances[i] - bets[i].iter().map(|b| b.amount).sum::<u128>()
                + record.returns.iter().sum::<u128>()
        );
    }
    while sim.time_ms < next_end + 15_000 {
        sim.block(200, vec![]);
    }
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Waiting)
    );
    sim.block(2_000, vec![]);
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Waiting)
    );
    let held = sim.chain.kernel.accounts[&account(&keys[3])].mine;
    let txs = sim.sign(vec![(&keys[3], book(1, held + MINE))]);
    assert!(!sim.block(200, txs).receipts[0].ok);
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Waiting)
    );
    let txs = sim.sign(vec![(&keys[3], book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let new_round = sim.chain.kernel.house.next_round - 1;
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Open {
            until_ms: sim.time_ms + 5_000,
            shared: Some(new_round)
        })
    );
    assert_eq!(
        sim.chain.houses.shared(new_round).unwrap().stage,
        Joining::Open {
            until_ms: sim.time_ms + 5_000
        }
    );
    let idle_deadline = sim.time_ms + 5_000;
    while sim.time_ms + 200 < idle_deadline {
        sim.block(200, vec![]);
        assert!(matches!(
            sim.chain.houses.shared(new_round).unwrap().stage,
            Joining::Open { .. }
        ));
    }
    sim.block(200, vec![]);
    assert_eq!(sim.time_ms, idle_deadline);
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Climb { shared: new_round })
    );
}

#[test]
fn a_winner_can_settle_before_a_hedging_mixed_book_finishes() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let hedge = Call::HouseBet(HouseBet {
        hand: None,
        game: EVERMORE,
        bets: vec![
            Bet {
                kind: evermore::FALL_BEFORE_1_5,
                amount: 57 * MINE / 100,
            },
            Bet {
                kind: 15,
                amount: MINE,
            },
        ],
    });
    let txs = sim.sign(vec![(&a, book(2, MINE)), (&b, hedge)]);
    let out = sim.block(200, txs);
    assert!(out.receipts.iter().all(|r| r.ok), "{:?}", out.receipts);
    let shared = sim.chain.kernel.house.next_round - 2;
    assert_eq!(
        sim.chain.kernel.house_shared[&shared].exposure,
        6 * MINE / 100
    );
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim.chain.houses.round(shared).is_none() {
            break;
        }
    }
    let record = sim
        .chain
        .houses
        .settled_records(&account(&a))
        .iter()
        .find(|r| r.id == shared)
        .unwrap();
    assert_eq!(record.returns, vec![106 * MINE / 100]);
    assert!(
        sim.chain.houses.round(shared + 1).is_some(),
        "the mixed book still holds its fall bet"
    );
    let c = sim.local.player_key(2);
    let txs = sim.sign(vec![(&c, book(1, MINE))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/not-now");
}

#[test]
fn a_gap_returns_the_open_ladder_whole_and_the_cycle_accepts_a_fresh_book() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let before_a = sim.chain.kernel.accounts[&account(&a)].mine;
    let before_b = sim.chain.kernel.accounts[&account(&b)].mine;
    let txs = sim.sign(vec![(&a, book(14, MINE)), (&b, book(24, 2 * MINE))]);
    assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    let id = sim.chain.kernel.house.next_round - 2;
    assert_eq!(sim.chain.kernel.house_shared[&id].books, 2);
    let gap = sim.chain.kernel.params.gap_ms;
    sim.block(gap + 1, vec![]);
    assert!(!sim.chain.kernel.house_shared.contains_key(&id));
    assert_eq!(sim.chain.kernel.accounts[&account(&a)].mine, before_a);
    assert_eq!(sim.chain.kernel.accounts[&account(&b)].mine, before_b);
    sim.block(200, vec![]);
    assert!(sim.chain.houses.shared(id).is_none());
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Waiting)
    );
    let txs = sim.sign(vec![(&a, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let fresh = sim.chain.kernel.house.next_round - 1;
    assert_eq!(
        sim.chain.houses.cycle(EVERMORE),
        Some(&LadderCycle::Open {
            until_ms: sim.time_ms + 5_000,
            shared: Some(fresh),
        })
    );
}

#[test]
fn a_window_across_the_a2_hour_keeps_open_exposure_and_counts_new_growth() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let genesis_ms = sim.chain.kernel.params.genesis_ms;
    let hour_ms = sim.chain.kernel.params.house.hour_ms;
    let hour = mine_kernel::house::hour_at(genesis_ms, hour_ms, sim.time_ms);
    let hour_end = genesis_ms + (hour + 1) * hour_ms;
    sim.block(hour_end - sim.time_ms - 1_000, vec![]);
    let txs = sim.sign(vec![(&a, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    assert_eq!(
        mine_kernel::house::hour_at(genesis_ms, hour_ms, sim.time_ms),
        hour
    );
    let id = sim.chain.kernel.house.next_round - 1;
    let first = sim.chain.kernel.house_shared[&id].exposure;
    assert_eq!(first, 3 * MINE / 100);
    let txs = sim.sign(vec![(&b, book(2, MINE))]);
    assert!(sim.block(1_000, txs).receipts[0].ok);
    assert_eq!(
        mine_kernel::house::hour_at(genesis_ms, hour_ms, sim.time_ms),
        hour + 1
    );
    let shared = &sim.chain.kernel.house_shared[&id];
    assert_eq!(shared.books, 2);
    assert_eq!(shared.exposure, 9 * MINE / 100);
    assert_eq!(sim.chain.kernel.house.open_profit, shared.exposure);
    assert_eq!(sim.chain.kernel.house.hour_profit, shared.exposure - first);
    assert_eq!(
        sim.chain.kernel.house_tables[&EVERMORE].hour_profit,
        shared.exposure - first
    );
}

#[test]
fn a_whole_round_return_restores_the_growth_counted_in_the_current_hour() {
    let local = local();
    let mut genesis = local.genesis();
    // Keep `round_max_ms` inside one A2 hour so the expiry return happens in the growth hour.
    genesis.params.house.hour_ms = genesis.params.house.round_max_ms;
    genesis.params.genesis_ms = local.start_ms - 5 * genesis.params.epoch_ms;
    let chain = genesis.build().expect("the settled-hour genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let other = sim.local.player_key(2);
    let genesis_ms = sim.chain.kernel.params.genesis_ms;
    let hour_ms = sim.chain.kernel.params.house.hour_ms;
    let hour = mine_kernel::house::hour_at(genesis_ms, hour_ms, sim.time_ms);
    let hour_end = genesis_ms + (hour + 1) * hour_ms;
    sim.block(hour_end - sim.time_ms - 1_000, vec![]);
    let txs = sim.sign(vec![(&a, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let opened = sim.time_ms;
    assert_eq!(
        mine_kernel::house::hour_at(genesis_ms, hour_ms, opened),
        hour
    );
    let id = sim.chain.kernel.house.next_round - 1;
    let txs = sim.sign(vec![(&b, book(2, MINE))]);
    assert!(sim.block(1_000, txs).receipts[0].ok);
    assert_eq!(
        mine_kernel::house::hour_at(genesis_ms, hour_ms, sim.time_ms),
        hour + 1
    );
    assert_eq!(sim.chain.kernel.house.hour_profit, 6 * MINE / 100);
    let restored = mine_kernel::State::from_bytes(
        sim.chain.kernel.params.clone(),
        &sim.chain.kernel.to_bytes(),
    )
    .expect("the kernel snapshot restores");
    assert_eq!(
        restored.house_shared.get(&id),
        sim.chain.kernel.house_shared.get(&id)
    );
    sim.chain.kernel = restored;

    let returned_at = opened + sim.chain.kernel.params.house.round_max_ms + 1;
    assert!(returned_at < hour_end + hour_ms);
    assert_eq!(
        mine_kernel::house::hour_at(genesis_ms, hour_ms, returned_at),
        hour + 1
    );
    let elapsed = returned_at - sim.time_ms;
    assert!(elapsed < sim.chain.kernel.params.gap_ms);
    let other_bets = vec![Bet {
        kind: 50,
        amount: MINE,
    }];
    let other_profit = mine_house::round::quote(VANE, &other_bets)
        .expect("the other book is valid")
        .max_profit;
    let txs = sim.sign(vec![(
        &other,
        Call::HouseBet(HouseBet {
            hand: None,
            game: VANE,
            bets: other_bets,
        }),
    )]);
    assert!(sim.block(elapsed, txs).receipts[0].ok);

    assert!(!sim.chain.kernel.house_shared.contains_key(&id));
    assert_eq!(sim.chain.kernel.house.open_profit, other_profit);
    assert_eq!(sim.chain.kernel.house.hour_profit, other_profit);
    assert_eq!(
        sim.chain.kernel.house_tables[&VANE].hour_profit,
        other_profit
    );
    assert_eq!(
        sim.chain
            .kernel
            .house_tables
            .get(&EVERMORE)
            .map_or(0, |table| table.hour_profit),
        0
    );
}

#[test]
fn returning_remaining_books_keeps_a_settled_rounds_hour_charge() {
    let mut sim = sim();
    let a = sim.local.player_key(0);
    let b = sim.local.player_key(1);
    let txs = sim.sign(vec![(&a, book(1, MINE)), (&b, book(2, MINE))]);
    assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    let first = sim.chain.kernel.house.next_round - 2;
    let before = &sim.chain.kernel;
    let charged = before.house.hour_profit;

    let inputs = mine_kernel::BlockInputs {
        height: before.height + 1,
        time_ms: before.time_ms + 200,
        beacon: None,
        seed: [0; 32],
        items: vec![mine_kernel::Item::Table(
            mine_kernel::TableInput::HouseSettle {
                round: first,
                returned: 0,
                jackpot: None,
            },
        )],
    };
    let (settled, effects) = mine_kernel::apply(before, &inputs);
    mine_kernel::invariants::check_block(before, &settled, &effects)
        .expect("the settlement preserves kernel invariants");
    assert!(effects.iter().any(|effect| matches!(
        effect,
        mine_kernel::Effect::HouseSettled { round, .. } if *round == first
    )));
    assert_eq!(settled.house_shared[&first].settled, 1);

    let inputs = mine_kernel::BlockInputs {
        height: settled.height + 1,
        time_ms: settled.time_ms + 200,
        beacon: None,
        seed: [0; 32],
        items: vec![mine_kernel::Item::Table(
            mine_kernel::TableInput::HouseReturn { round: first + 1 },
        )],
    };
    let (returned, effects) = mine_kernel::apply(&settled, &inputs);
    mine_kernel::invariants::check_block(&settled, &returned, &effects)
        .expect("returning the remaining books preserves kernel invariants");
    assert!(effects.iter().any(|effect| matches!(
        effect,
        mine_kernel::Effect::HouseReturned { round, .. } if *round == first + 1
    )));
    assert!(!returned.house_shared.contains_key(&first));
    assert_eq!(returned.house.hour_profit, charged);
    assert_eq!(returned.house_tables[&EVERMORE].hour_profit, charged);
}

#[test]
fn replacing_the_game_registry_removes_the_old_cycle_leaf_from_the_root() {
    static WITHOUT_LADDER: mine_house::games::Registry = mine_house::games::Registry(&[
        &mine_house::games::roulette::Roulette,
        &mine_house::games::dragon_tiger::DragonTiger,
    ]);
    let mut sim = sim();
    assert!(sim.chain.houses.cycle(EVERMORE).is_some());
    sim.chain.houses = mine_house::Houses::with(WITHOUT_LADDER);
    sim.block(200, vec![]);
    let key = mine_node::exec::house_key(&mine_house::state::cycle_key(EVERMORE));
    assert!(sim.chain.leaf(&key).is_none());
    assert_eq!(sim.chain.root(), sim.chain.rebuilt_root());
}
