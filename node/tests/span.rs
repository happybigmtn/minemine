//! Span, the Adit's Blackjack (game 104), through the node: a book is accepted with its worst
//! case reserved (8.5 times the stake, 8 times as profit) and the exact C of its stake credited;
//! every choice is the player's `houseAct`, its cards drawn from the next view's seed; a double
//! or split is raised from the player's MINE and credits the exact C of its stake; insurance
//! credits its own exact C given the shoe at the offer; a last raise leaves one step the timeout
//! rule makes at once; the round settles by the engine's rules, its record's outcome replays, the
//! balance moves by the net; and a hand left alone stands after thirty seconds.

use commonware_cryptography::{ed25519, Signer as _};
use mine_edge_rules::blackjack::Play;
use mine_house::games::span::{
    self, cost_parts, insurance_cost, replay, Phase, DECLINE, DOUBLE, END, HIT, INSURE, MAIN,
    SPLIT, STAND,
};
use mine_house::games::SPAN;
use mine_house::{Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, MINE};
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

fn book(unit: u128) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game: SPAN,
        bets: vec![Bet {
            kind: MAIN,
            amount: unit,
        }],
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

/// Blocks until the round waits for the player's own choice (insurance or a hand), or is gone.
/// The step that only lets a last raise's C be credited is the timeout rule's, at once.
fn wait(sim: &mut Sim, round: u64, list: &[Bet]) -> Option<(u32, Vec<u8>)> {
    for _ in 0..8 {
        match sim.chain.houses.round(round) {
            None => return None,
            Some(r) if matches!(r.stage, Stage::Choose { .. }) => {
                let t = replay(list, &r.shown).unwrap();
                if matches!(t.phase, Phase::Insurance | Phase::Player) {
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

fn add(a: (u128, u128), b: (u128, u128)) -> (u128, u128) {
    let f = a.1 + b.1;
    (a.0 + b.0 + f / SCALE, f % SCALE)
}

#[test]
fn span_rounds_by_basic_strategy_credit_the_exact_c_and_settle_by_the_rules() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    let unit = 2 * MINE;
    let list = [Bet {
        kind: MAIN,
        amount: unit,
    }];
    let (mut doubles, mut splits, mut insured, mut naturals, mut won, mut lost) =
        (0, 0, 0, 0, 0, 0);
    for n in 0..60 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(unit)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let kr = sim.chain.kernel.house_rounds[&id];
        assert_eq!(kr.stake, unit);
        assert_eq!(kr.most_stake, unit / 2 * 17);
        assert_eq!(kr.max_profit, 8 * unit);
        let mut want = cost_parts(unit).unwrap();
        assert_eq!(
            (kr.cost, kr.cost_frac),
            want,
            "the stake's exact C at acceptance"
        );
        let mut stake = unit;
        while let Some((step, shown)) = wait(&mut sim, id, &list) {
            let t = replay(&list, &shown).unwrap();
            let kr = sim.chain.kernel.house_rounds[&id];
            assert_eq!((kr.cost, kr.cost_frac), want, "C so far");
            assert_eq!(kr.stake, stake);
            let choice = match t.phase {
                // Insure every other ace, to see its C credited.
                Phase::Insurance if n % 2 == 0 => INSURE,
                Phase::Insurance => DECLINE,
                _ => match span::advice(&t).unwrap() {
                    Play::Hit => HIT,
                    Play::Stand => STAND,
                    Play::Double => DOUBLE,
                    Play::Split => SPLIT,
                },
            };
            let mine = sim.chain.kernel.accounts[&who].mine;
            assert_eq!(send(&mut sim, &player, act(id, step, choice)), "");
            let add_stake = t.allows(choice).unwrap();
            assert_eq!(sim.chain.kernel.accounts[&who].mine, mine - add_stake);
            stake += add_stake;
            match choice {
                DOUBLE | SPLIT => {
                    want = add(want, cost_parts(unit).unwrap());
                    if choice == DOUBLE {
                        doubles += 1;
                    } else {
                        splits += 1;
                    }
                }
                INSURE => {
                    let (n, tens) = t.offer.unwrap();
                    let c = insurance_cost(tens, n);
                    let a = unit / 2 * c.num;
                    want = add(want, (a / c.den, (a % c.den) * SCALE / c.den));
                    insured += 1;
                }
                _ => {}
            }
        }
        // Settled by the rules: the record's outcome replays to its return.
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.id, id);
        assert_eq!(record.outcome.last(), Some(&END));
        let t = replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert_eq!(t.phase, Phase::Over);
        assert_eq!(t.staked(), stake);
        assert_eq!(record.returns, vec![t.returns().unwrap()]);
        let returned = record.returns[0];
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - stake + returned,
            "the balance moves by the net"
        );
        let cap = mine_kernel::num::part(stake, 99);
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
        if t.hands[0].natural() && returned == unit * 5 / 2 {
            naturals += 1;
        }
        if returned > stake {
            won += 1;
        } else if returned < stake {
            lost += 1;
        }
    }
    assert!(doubles > 0 && won > 0 && lost > 0, "{doubles} {won} {lost}");
    eprintln!("doubles {doubles} splits {splits} insured {insured} naturals {naturals}");
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_hand_left_alone_stands_after_thirty_seconds_and_a_wrong_choice_is_refused() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    let unit = MINE;
    let list = [Bet {
        kind: MAIN,
        amount: unit,
    }];
    for _ in 0..30 {
        assert_eq!(send(&mut sim, &player, book(unit)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let Some((step, shown)) = wait(&mut sim, id, &list) else {
            continue;
        };
        let t = replay(&list, &shown).unwrap();
        if t.phase != Phase::Player || t.hands[0].cards.len() != 2 {
            // Settle this one by standing or declining, and try again.
            let mut next = Some((step, shown));
            while let Some((s, sh)) = next {
                let c = match replay(&list, &sh).unwrap().phase {
                    Phase::Insurance => DECLINE,
                    _ => STAND,
                };
                assert_eq!(send(&mut sim, &player, act(id, s, c)), "");
                next = wait(&mut sim, id, &list);
            }
            continue;
        }
        // Refused: insurance under anything but an ace, a step that is not this one, another
        // account's choice.
        assert_eq!(
            send(&mut sim, &player, act(id, step, INSURE)),
            "house/not-now"
        );
        assert_eq!(
            send(&mut sim, &player, act(id, step + 1, STAND)),
            "house/not-now"
        );
        let other = sim.local.player_key(2);
        assert_eq!(
            send(&mut sim, &other, act(id, step, STAND)),
            "house/not-your-round"
        );
        if t.allows(SPLIT).is_err() {
            assert_eq!(
                send(&mut sim, &player, act(id, step, SPLIT)),
                "house/not-now"
            );
        }
        // Thirty seconds of nothing: the hand stands, the dealer plays, the round settles.
        let before = sim.chain.houses.round(id).unwrap().step;
        sim.block(31_000, vec![]);
        for _ in 0..4 {
            if sim.chain.houses.round(id).is_none() {
                break;
            }
            sim.block(200, vec![]);
        }
        assert!(
            sim.chain.houses.round(id).is_none(),
            "settled after standing"
        );
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        let t = replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert_eq!(t.hands.len(), 1);
        assert_eq!(t.hands[0].cards.len(), 2, "it stood on its two cards");
        assert!(before >= 1);
        return;
    }
    panic!("no round waited for a choice at two cards in thirty");
}
