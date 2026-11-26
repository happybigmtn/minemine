//! Vane (Dice, game 108) and Equinox (coin flip, game 109) through the node.
//!
//! - **Vane**: a book of four sides settles from the next view's seed on one mark, every bet's
//!   return the rule's on that mark, the balance moving by the net and EDGE equal to the book's C.
//! - **Equinox**: a book's first flip is drawn from the next view's seed, its bets' C credited at
//!   acceptance; a bet that reaches its rung waits for the player; a ride credits its exact C and
//!   its flip comes in the next block, by the timeout rule; TAKE keeps the rung; a choice not made
//!   in time is TAKE; every record's outcome replays to its returns and the balance moves by the
//!   net; EDGE is the acceptance's C and every ride's.

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::equinox::{
    self, replay, ride_edge, Fate, END, RIDE_DAY, RIDE_NIGHT, TAKE, TAKE_MARK,
};
use mine_house::games::vane::{Side, OVER};
use mine_house::games::{EQUINOX, VANE};
use mine_house::{Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, GameId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

const SCALE: u128 = mine_house::round::SCALE;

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

fn book(game: GameId, bets: &[Bet]) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game,
        bets: bets.to_vec(),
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

fn add(a: (u128, u128), b: (u128, u128)) -> (u128, u128) {
    let f = a.1 + b.1;
    (a.0 + b.0 + f / SCALE, f % SCALE)
}

#[test]
fn a_vane_book_of_four_sides_settles_on_one_mark_by_the_rule() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    let list = [
        Bet {
            kind: 50,
            amount: MINE,
        },
        Bet {
            kind: OVER + 75,
            amount: MINE,
        },
        Bet {
            kind: 25,
            amount: 5 * MINE,
        },
        Bet {
            kind: OVER + 95,
            amount: MINE,
        },
    ];
    let mut marks = std::collections::BTreeSet::new();
    for _ in 0..12 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(VANE, &list)), "");
        for _ in 0..4 {
            if sim.chain.houses.rounds().count() == 0 {
                break;
            }
            sim.block(200, vec![]);
        }
        assert_eq!(sim.chain.houses.rounds().count(), 0, "settled");
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.game, VANE);
        let [r] = record.outcome[..] else {
            panic!("one mark");
        };
        assert!(r < 100);
        marks.insert(r);
        let by_rule: Vec<u128> = list
            .iter()
            .map(|b| {
                let s = Side::of(b.kind).unwrap();
                if s.wins(r) {
                    b.amount * mine_house::games::vane::hundredths(s.marks()) / 100
                } else {
                    0
                }
            })
            .collect();
        assert_eq!(record.returns, by_rule);
        let returned: u128 = by_rule.iter().sum();
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - 8 * MINE + returned
        );
        let q = mine_house::round::quote(VANE, &list).unwrap();
        assert_eq!(record.edge, q.cost.min(mine_kernel::num::part(8 * MINE, 99)));
        assert_eq!(
            q.cost,
            MINE / 50 + MINE * 208 / 10_000 + MINE / 10 + MINE / 50
        );
    }
    assert!(marks.len() > 6, "the vane rests on many marks: {marks:?}");
}

/// Blocks until the round waits for the player's TAKE or ride, or is gone. A ride's flip is the
/// timeout rule's, a block later.
fn wait(sim: &mut Sim, round: u64, list: &[Bet]) -> Option<(u32, Vec<u8>)> {
    for _ in 0..8 {
        match sim.chain.houses.round(round) {
            None => return None,
            Some(r) if matches!(r.stage, Stage::Choose { .. }) => {
                let d = replay(list, &r.shown).unwrap();
                if d.waiting() {
                    return Some((r.step, r.shown.clone()));
                }
                sim.block(200, vec![]);
            }
            Some(_) => {
                sim.block(200, vec![]);
            }
        }
    }
    panic!("the round neither waited for the player nor settled");
}

#[test]
fn equinox_rounds_ride_take_and_time_out_by_the_rule_with_their_exact_c() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    // DAY 1, NIGHT 1, DAY 3 and NIGHT 2: four bets of the ladder.
    let list = [
        Bet {
            kind: 1,
            amount: MINE,
        },
        Bet {
            kind: 11,
            amount: MINE,
        },
        Bet {
            kind: 3,
            amount: MINE,
        },
        Bet {
            kind: 12,
            amount: MINE,
        },
    ];
    let (mut rides, mut takes, mut timeouts, mut won) = (0, 0, 0, 0);
    for n in 0..24 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(EQUINOX, &list)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let kr = sim.chain.kernel.house_rounds[&id];
        assert_eq!(kr.stake, 4 * MINE);
        assert_eq!(kr.most_stake, 4 * MINE);
        assert_eq!(kr.max_profit, 2 * MINE * 83_668 / 100 - 4 * MINE);
        assert!(kr.long);
        let mut want = (MINE * 14 / 100, 0);
        assert_eq!((kr.cost, kr.cost_frac), want, "the bets' C at acceptance");
        let mut ridden = false;
        while let Some((step, shown)) = wait(&mut sim, id, &list) {
            let d = replay(&list, &shown).unwrap();
            let kr = sim.chain.kernel.house_rounds[&id];
            assert!(kr.decided, "a flip has been shown");
            assert_eq!((kr.cost, kr.cost_frac), want, "C so far");
            // Ride once a round on the face the round's number names, then take; every third
            // round lets its first choice time out.
            if n % 3 == 2 && !ridden {
                ridden = true;
                sim.block(equinox::DECISION_MS + 500, vec![]);
                for _ in 0..3 {
                    sim.block(200, vec![]);
                }
                let after = sim.chain.houses.round(id).map(|r| r.shown.clone());
                let rec = sim.chain.houses.settled_records(&who).first().cloned();
                let took = match after {
                    Some(s) => s.get(shown.len()) == Some(&(TAKE_MARK + TAKE)),
                    None => rec.is_some_and(|r| {
                        r.id == id && r.outcome.get(shown.len()) == Some(&(TAKE_MARK + TAKE))
                    }),
                };
                assert!(took, "a choice not made in time is TAKE");
                timeouts += 1;
                continue;
            }
            let choice = if ridden {
                TAKE
            } else if n % 2 == 0 {
                RIDE_DAY
            } else {
                RIDE_NIGHT
            };
            ridden = true;
            // A choice the round does not take now is refused before it is drawn.
            assert_eq!(send(&mut sim, &player, act(id, step, 3)), "house/not-now");
            let mine = sim.chain.kernel.accounts[&who].mine;
            assert_eq!(send(&mut sim, &player, act(id, step, choice)), "");
            assert_eq!(
                sim.chain.kernel.accounts[&who].mine, mine,
                "a ride stakes no more MINE"
            );
            if choice == TAKE {
                takes += 1;
            } else {
                rides += 1;
                for l in d.lamps.iter().filter(|l| l.fate == Fate::Reached) {
                    let f = ride_edge(l.wins).unwrap();
                    let a = l.stake * f.num;
                    want = add(want, (a / f.den, (a % f.den) * SCALE / f.den));
                }
                // The ride's step is drawn from the next view's seed: its C is credited then, before
                // its flip (checked at the next choice, and in the record's EDGE).
                sim.block(200, vec![]);
                if let Some(kr) = sim.chain.kernel.house_rounds.get(&id) {
                    if sim
                        .chain
                        .houses
                        .round(id)
                        .is_some_and(|r| r.shown.last() == Some(&(TAKE_MARK + choice)))
                    {
                        assert_eq!(
                            (kr.cost, kr.cost_frac),
                            want,
                            "the ride's C, before its flip"
                        );
                    }
                }
            }
        }
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.id, id);
        assert_eq!(record.outcome.last(), Some(&END));
        let d = replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert!(d.done());
        assert_eq!(record.returns, d.returns().unwrap());
        let returned: u128 = record.returns.iter().sum();
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - 4 * MINE + returned,
            "the balance moves by the net"
        );
        let cap = mine_kernel::num::part(4 * MINE, 99);
        let (eff_cost, eff_frac) = if want.0 > cap || (want.0 == cap && want.1 > 0) {
            (cap, 0)
        } else {
            (want.0, want.1)
        };
        assert!(
            record.edge == eff_cost || (eff_frac > 0 && record.edge == eff_cost + 1),
            "EDGE is the capped C: {} for {eff_cost}",
            record.edge,
        );
        if returned > 4 * MINE {
            won += 1;
        }
    }
    assert!(
        rides > 3 && takes > 3 && timeouts > 3,
        "{rides} {takes} {timeouts}"
    );
    assert!(won > 0);
}
