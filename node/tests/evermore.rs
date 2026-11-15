//! Evermore, the Adit's Crash (game 103), through the node: a shared ladder. Books join one round
//! in its window, as one exposure the kernel works out from what each returns at every end of the
//! stair; then one tread a block, each drawn from the seed of the view after the block before. A
//! book leaves at its own tread, at the top, or by a step-off that counts at the tread it stands
//! on when it lands and settles in that block; the rest fall with the stair. Every book's EDGE is
//! 3% of its stake, credited at acceptance, however it left.

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::evermore::{self, STEP_OFF, TOP};
use mine_house::games::EVERMORE;
use mine_house::rules::ladder_read;
use mine_house::{Bet, HouseAct, HouseBet, Joining};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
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

fn book(tread: u32, amount: u128) -> Call {
    Call::HouseBet(HouseBet {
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
                .map(|s| (&s.key, book(s.tread, s.stake)))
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
        assert_eq!(sh.returns.len(), TOP as usize + 1);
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
                    .map(|&i| (&seats[i].key, step_off(seats[i].id)))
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
            let record = sim.chain.houses.recent(&s.who)[0].clone();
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
    let txs = sim.sign(vec![
        (&a, book(1, held + MINE)),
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
    let txs = sim.sign(vec![(&key, book(14, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let id = sim.chain.kernel.house.next_round - 1;
    for _ in 0..100 {
        sim.block(200, vec![]);
        if sim.chain.houses.shared(id).is_some_and(|s| {
            matches!(s.stage, Joining::Climb { .. }) && (1..14).contains(&s.rung)
        }) {
            let txs = sim.sign(vec![(&key, step_off(id))]);
            let out = sim.block(200, txs);
            assert_eq!(out.receipts[0].why, "house/not-now");
            assert!(sim.chain.houses.round(id).is_some());
            return;
        }
    }
    panic!("the test stair never reached a tread before the automatic target");
}

#[test]
fn the_next_window_is_measured_from_the_end_of_the_previous_stair() {
    let mut sim = sim();
    let key = sim.local.player_key(0);
    let txs = sim.sign(vec![(&key, book(1, MINE))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let first = sim.chain.kernel.house.next_round - 1;
    let ended = loop {
        sim.block(200, vec![]);
        if sim.chain.houses.shared(first).is_some_and(|s| matches!(s.stage, Joining::Ended { .. })) {
            break sim.chain.kernel.time_ms;
        }
    };
    let txs = sim.sign(vec![(&key, book(1, MINE))]);
    assert!(sim.block(2_000, txs).receipts[0].ok);
    let second = sim.chain.kernel.house.next_round - 1;
    assert_eq!(
        sim.chain.houses.shared(second).unwrap().stage,
        Joining::Open { until_ms: ended + 15_000 },
        "the next window began when the preceding stair ended"
    );
}
