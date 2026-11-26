//! Ridge, the Adit's Craps (game 102), through the node: a book is accepted with its worst case
//! reserved and nothing credited; every roll is the player's `houseAct`, drawn from the next
//! view's seed, and credits exactly the C of what was at risk on it; odds are raised from the
//! player's MINE; a YES comes down between rolls; a Pass Line never does; the round settles by
//! itself once every bet is decided, pays what the table says, and its record's outcome replays.

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::craps::{self, k, ODDS, ROLL, SETTLE, TAKE};
use mine_house::games::CRAPS;
use mine_house::{Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, GameId, MINE};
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

fn book(game: GameId, bets: &[(u64, u128)]) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game,
        bets: bets
            .iter()
            .map(|&(kind, amount)| Bet { kind, amount })
            .collect(),
    })
}

fn act(round: u64, step: u32, action: u8) -> Call {
    Call::HouseAct(HouseAct {
        round,
        step,
        action,
    })
}

/// Blocks until the round waits for the player or is gone; its step and what it has shown.
fn wait(sim: &mut Sim, round: u64) -> Option<(u32, Vec<u8>)> {
    for _ in 0..8 {
        match sim.chain.houses.round(round) {
            None => return None,
            Some(r) if matches!(r.stage, Stage::Choose { .. }) => {
                let t = craps::replay(&r.bets, &r.shown).unwrap();
                // A round whose bets are all decided is settled by its timeout rule, not the player.
                if !t.done() {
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

fn send(sim: &mut Sim, key: &ed25519::PrivateKey, call: Call) -> String {
    let txs = sim.sign(vec![(key, call)]);
    let out = sim.block(200, txs);
    if out.receipts[0].ok {
        String::new()
    } else {
        out.receipts[0].why.clone()
    }
}

/// C of a list of charges in whole units and 10^-18 of a unit, rounded down once.
fn cost(charges: &[mine_house::Charge]) -> (u128, u128) {
    mine_house::round::cost_of(charges).unwrap()
}

/// C credited step by step, as the kernel sums the steps: each step's C rounded down to 10^-18 of
/// a unit, then added with the carry.
fn credited(list: &[Bet], shown: &[u8]) -> (u128, u128) {
    const SCALE: u128 = mine_house::round::SCALE;
    let (mut whole, mut frac) = (0u128, 0u128);
    for n in 1..=shown.len() {
        let (w, f) = cost(&craps::replay(list, &shown[..n]).unwrap().charges);
        frac += f;
        whole += w + frac / SCALE;
        frac %= SCALE;
    }
    (whole, frac)
}

#[test]
fn a_ridge_round_rolls_by_the_player_credits_c_per_working_roll_and_settles_by_itself() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    let bets = [
        (k::PASS, 10 * MINE),
        (k::YES + 2, 6 * MINE),  // YES 6
        (k::HARD + 2, 5 * MINE), // Hard 8
        (k::FIELD, MINE),
        (k::COME, 2 * MINE),
    ];
    let staked: u128 = bets.iter().map(|b| b.1).sum();
    let mut played = 0;
    let mut odds_taken = 0;
    let mut pass_refused = 0;
    for _ in 0..12 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(CRAPS, &bets)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let kr = sim.chain.kernel.house_rounds[&id];
        assert_eq!(kr.stake, staked);
        assert_eq!(
            kr.most_stake,
            staked + 12 * MINE,
            "1x odds on the Pass Line and the Come"
        );
        assert_eq!(
            (kr.cost, kr.cost_frac),
            (0, 0),
            "nothing credited before a roll"
        );
        let list: Vec<Bet> = bets
            .iter()
            .map(|&(kind, amount)| Bet { kind, amount })
            .collect();
        let mut stake = staked;
        let mut events: Vec<u8> = Vec::new();
        while let Some((step, shown)) = wait(&mut sim, id) {
            // What is shown is the past only: the table replays it, and the kernel has credited
            // exactly the C of every roll drawn so far.
            assert!(shown.starts_with(&events));
            let t = craps::replay(&list, &shown).unwrap();
            events = shown.clone();
            let kr = sim.chain.kernel.house_rounds[&id];
            assert_eq!(
                (kr.cost, kr.cost_frac),
                credited(&list, &shown),
                "C so far is the rolls' C"
            );
            // A Pass Line with its point never comes down.
            if t.lamps[0].point.is_some() && pass_refused == 0 {
                assert_eq!(
                    send(&mut sim, &player, act(id, step, TAKE)),
                    "house/not-now"
                );
                pass_refused += 1;
                continue;
            }
            // Odds behind the Pass Line once it has its point.
            if t.allows(ODDS).is_ok() {
                let mine = sim.chain.kernel.accounts[&who].mine;
                assert_eq!(send(&mut sim, &player, act(id, step, ODDS)), "");
                assert_eq!(
                    sim.chain.kernel.accounts[&who].mine,
                    mine - 10 * MINE,
                    "the odds are locked"
                );
                stake += 10 * MINE;
                odds_taken += 1;
                continue;
            }
            // The YES comes down after its second working roll, if it is still up.
            if t.lamps[1].rolls >= 2 && t.allows(TAKE + 1).is_ok() {
                assert_eq!(send(&mut sim, &player, act(id, step, TAKE + 1)), "");
                continue;
            }
            assert_eq!(send(&mut sim, &player, act(id, step, ROLL)), "");
        }
        // Settled: by the table's returns, its record's outcome the events then SETTLE.
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.id, id);
        assert_eq!(record.outcome.last(), Some(&SETTLE));
        let t = craps::replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert!(t.done());
        assert_eq!(record.returns, t.returns().unwrap());
        let returned: u128 = record.returns.iter().sum();
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - stake + returned,
            "the balance moves by the net"
        );
        // The account's EDGE carries its 10^-18 remainders from round to round: a round issues its
        // whole units, and one more when the carry passes a unit.
        let c = credited(&list, &t.events).0;
        let cap = mine_kernel::num::part(stake, 99);
        let eff_c = c.min(cap);
        assert!(
            record.edge == eff_c || (eff_c == c && record.edge == c + 1),
            "EDGE is the capped C: {} for {eff_c}",
            record.edge
        );
        played += 1;
    }
    assert_eq!(played, 12);
    assert!(
        odds_taken > 0 && pass_refused > 0,
        "odds {odds_taken}, refusals {pass_refused}"
    );
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_round_whose_last_bet_comes_down_settles_at_once_and_a_wrong_choice_is_refused() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    for _ in 0..20 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(
            send(&mut sim, &player, book(CRAPS, &[(k::NO + 5, 11 * MINE)])),
            ""
        ); // NO 10
        let id = sim.chain.kernel.house.next_round - 1;
        let Some((step, shown)) = wait(&mut sim, id) else {
            continue;
        };
        let list = [Bet {
            kind: k::NO + 5,
            amount: 11 * MINE,
        }];
        let t = craps::replay(&list, &shown).unwrap();
        assert_eq!(t.rolls.len(), 1);
        // No odds behind a NO, no settling while it is up, nothing at another step.
        assert_eq!(
            send(&mut sim, &player, act(id, step, ODDS)),
            "house/not-now"
        );
        assert_eq!(
            send(&mut sim, &player, act(id, step, SETTLE)),
            "house/not-now"
        );
        assert_eq!(
            send(&mut sim, &player, act(id, step + 1, TAKE)),
            "house/not-now"
        );
        // Down: the stake back whole, EDGE for the one roll it worked.
        assert_eq!(send(&mut sim, &player, act(id, step, TAKE)), "");
        for _ in 0..3 {
            if sim.chain.houses.round(id).is_none() {
                break;
            }
            sim.block(200, vec![]);
        }
        assert!(sim.chain.houses.round(id).is_none());
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.returns, vec![11 * MINE]);
        assert!(
            record.edge.abs_diff(11 * MINE / 132) <= 1,
            "one roll's C of a NO 10: 1/132"
        );
        assert_eq!(sim.chain.kernel.accounts[&who].mine, before);
        return;
    }
    panic!("no NO 10 survived its first roll in twenty rounds");
}

#[test]
fn next_on_a_middle_total_and_the_bonus_bets_ride_a_hand_through_the_node() {
    let mut sim = sim();
    let player = sim.local.player_key(2);
    let who = account(&player);
    let bets = [
        (k::NEXT + 2, MINE), // NEXT 6
        (k::HARD + 1, MINE), // Hard 6
        (k::LOW, MINE),
        (k::HIGH, MINE),
        (k::WHOLE, MINE),
        (k::BEACONS, MINE),
        (k::CAIRN, MINE),
    ];
    let list: Vec<Bet> = bets
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let staked: u128 = bets.iter().map(|b| b.1).sum();
    let mut longest = 0;
    let mut progressed = false;
    for _ in 0..6 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(CRAPS, &bets)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let kr = sim.chain.kernel.house_rounds[&id];
        assert_eq!((kr.stake, kr.most_stake), (staked, staked));
        assert!(
            kr.long,
            "BEACONS, CAIRN and WHOLE RIDGE make it a long shot"
        );
        assert_eq!(
            kr.max_profit,
            MINE * 11 / 2 + 9 * MINE + 33 * MINE + 33 * MINE + 170 * MINE + 999 * MINE + 100 * MINE,
            "every bet's best win, summed"
        );
        while let Some((step, shown)) = wait(&mut sim, id) {
            let t = craps::replay(&list, &shown).unwrap();
            // NEXT is decided by the first roll; the bonus bets ride on.
            assert!(t.lamps[0].fate.decided());
            if t.lamps[5].progress() > 0 || t.lamps[6].progress() > 0 {
                progressed = true;
            }
            let kr = sim.chain.kernel.house_rounds[&id];
            assert_eq!((kr.cost, kr.cost_frac), credited(&list, &shown), "C so far");
            // A bonus bet never comes down.
            assert_eq!(
                send(&mut sim, &player, act(id, step, TAKE + 5)),
                "house/not-now"
            );
            assert_eq!(send(&mut sim, &player, act(id, step, ROLL)), "");
        }
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.id, id);
        let t = craps::replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert_eq!(record.returns, t.returns().unwrap());
        longest = longest.max(t.rolls.len());
        let returned: u128 = record.returns.iter().sum();
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - staked + returned,
            "the balance moves by the net"
        );
        let c = credited(&list, &t.events).0;
        let cap = mine_kernel::num::part(staked, 99);
        let eff_c = c.min(cap);
        assert!(
            record.edge == eff_c || (eff_c == c && record.edge == c + 1),
            "EDGE {} for {eff_c}",
            record.edge
        );
    }
    assert!(longest > 1, "a hand of more than one roll");
    assert!(progressed, "a beacon lit or a stone laid in six hands");
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

fn proven_leaf(sim: &Sim, key: Vec<u8>) -> Vec<u8> {
    let key = mine_node::exec::house_key(&key);
    let (leaf, proof) = sim.chain.prove(&key);
    proof
        .verify(&sim.chain.root(), &key, leaf.as_deref())
        .expect("leaf proves against the block root");
    let leaf = leaf.expect("leaf exists");
    let mut altered = leaf.clone();
    altered[0] ^= 1;
    assert!(proof
        .verify(&sim.chain.root(), &key, Some(&altered))
        .is_err());
    leaf
}

fn check_history(bets: &[Bet], events: &[u8]) -> usize {
    let expected: Vec<[u8; 2]> = events.iter().filter_map(|&e| craps::dice_of(e)).collect();
    let mut point = None;
    for dice in &expected {
        let total = dice[0] + dice[1];
        point = match point {
            None if [4, 5, 6, 8, 9, 10].contains(&total) => Some(total),
            Some(p) if total == p || total == 7 => None,
            other => other,
        };
    }
    let view = mine_house::view::craps(bets, events).expect("proven history replays");
    let rolls: Vec<[u8; 2]> = view
        .get("rolls")
        .unwrap()
        .as_arr()
        .unwrap()
        .iter()
        .map(|roll| {
            let dice = roll.as_arr().unwrap();
            [
                dice[0].as_int().unwrap() as u8,
                dice[1].as_int().unwrap() as u8,
            ]
        })
        .collect();
    assert_eq!(rolls, expected, "every roll is shown in order");
    assert_eq!(
        view.get("puck").and_then(|p| p.as_int()),
        point.map(i64::from)
    );
    rolls.len()
}

#[test]
fn new_total_bets_play_whole_hands_with_proven_roll_history() {
    let mut sim = sim();
    let player = sim.local.player_key(3);
    let who = account(&player);
    assert_eq!(
        send(&mut sim, &player, book(CRAPS, &[(32, MINE)])),
        "house/no-such-bet",
        "retired Any Craps cannot be booked"
    );
    let mut bets = vec![(k::PASS, MINE)];
    bets.extend((38..=45).map(|kind| (kind, MINE)));
    bets.push((k::CAIRN, MINE));
    let list: Vec<Bet> = bets
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let staked = 10 * MINE;
    let expected_profit = 3 * MINE
        + 2 * (23 * MINE / 4)
        + 2 * (14 * MINE / 5)
        + 2 * (7 * MINE / 50)
        + 2 * (3 * MINE / 10)
        + 100 * MINE;
    let mut longest = 0;
    let mut odds_taken = 0;
    for _ in 0..8 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(CRAPS, &bets)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let money = sim.chain.kernel.house_rounds[&id];
        assert_eq!((money.stake, money.most_stake), (staked, staked + MINE));
        assert_eq!(money.max_profit, expected_profit);
        let mut stake = staked;
        let mut earlier = Vec::new();
        while let Some((step, shown)) = wait(&mut sim, id) {
            let leaf = proven_leaf(&sim, mine_house::state::round_key(id));
            let open = mine_house::state::decode_round(&leaf).unwrap();
            assert_eq!(open.bets, list);
            assert_eq!(open.shown, shown);
            assert!(shown.starts_with(&earlier));
            longest = longest.max(check_history(&open.bets, &open.shown));
            earlier = shown.clone();
            let table = craps::replay(&list, &shown).unwrap();
            if table.allows(ODDS).is_ok() {
                assert_eq!(send(&mut sim, &player, act(id, step, ODDS)), "");
                stake += MINE;
                odds_taken += 1;
            } else {
                assert_eq!(send(&mut sim, &player, act(id, step, ROLL)), "");
            }
        }
        assert!(sim
            .chain
            .prove(&mine_node::exec::house_key(&mine_house::state::recent_key(&who)))
            .0
            .is_none());
        let record = &sim.chain.houses.settled_records(&who)[0];
        assert_eq!(record.id, id);
        assert_eq!(record.bets, list);
        assert!(record.outcome.starts_with(&earlier));
        assert_eq!(record.outcome.last(), Some(&SETTLE));
        longest = longest.max(check_history(&record.bets, &record.outcome));
        let table = craps::replay(&list, &record.outcome[..record.outcome.len() - 1]).unwrap();
        assert_eq!(record.returns, table.returns().unwrap());
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - stake + record.returns.iter().sum::<u128>()
        );
        let cost = credited(&list, &table.events).0;
        let cap = mine_kernel::num::part(stake, 99);
        let eff_cost = cost.min(cap);
        assert!(record.edge == eff_cost || (eff_cost == cost && record.edge == cost + 1));
    }
    assert!(longest > 1, "a hand had more than one roll");
    assert!(odds_taken > 0, "a contract took odds");
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn prebooked_come_and_dont_come_take_odds_after_their_points_through_the_node() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    let bets = [
        (k::COME, 2 * MINE),
        (k::DONT_COME, 2 * MINE),
        (k::CAIRN, MINE),
    ];
    let list: Vec<Bet> = bets
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let mut seen = [false, false];
    for _ in 0..12 {
        let before = sim.chain.kernel.accounts[&who].mine;
        assert_eq!(send(&mut sim, &player, book(CRAPS, &bets)), "");
        let id = sim.chain.kernel.house.next_round - 1;
        let money = sim.chain.kernel.house_rounds[&id];
        assert_eq!((money.stake, money.most_stake), (5 * MINE, 9 * MINE));
        let mut stake = 5 * MINE;
        while let Some((step, shown)) = wait(&mut sim, id) {
            let table = craps::replay(&list, &shown).unwrap();
            if let Some(i) = (0..2u8).find(|i| table.allows(ODDS + i).is_ok()) {
                assert!(table.lamps[usize::from(i)].point.is_some());
                let balance = sim.chain.kernel.accounts[&who].mine;
                assert_eq!(send(&mut sim, &player, act(id, step, ODDS + i)), "");
                assert_eq!(sim.chain.kernel.accounts[&who].mine, balance - 2 * MINE);
                stake += 2 * MINE;
                seen[usize::from(i)] = true;
            } else {
                assert_eq!(send(&mut sim, &player, act(id, step, ROLL)), "");
            }
        }
        let record = &sim.chain.houses.settled_records(&who)[0];
        assert_eq!(record.id, id);
        assert_eq!(game_returns(&list, &record.outcome), record.returns);
        assert_eq!(
            sim.chain.kernel.accounts[&who].mine,
            before - stake + record.returns.iter().sum::<u128>()
        );
        if seen == [true, true] {
            break;
        }
    }
    assert_eq!(
        seen,
        [true, true],
        "both prebooked Come contracts took odds"
    );
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

fn game_returns(bets: &[Bet], outcome: &[u8]) -> Vec<u128> {
    mine_house::games::game(CRAPS)
        .unwrap()
        .settle(bets, outcome)
        .expect("record settles by the rules")
}
