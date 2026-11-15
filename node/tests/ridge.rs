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
        let record = sim.chain.houses.recent(&who)[0].clone();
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
        assert!(
            record.edge == c || record.edge == c + 1,
            "EDGE is the C of every roll, exactly: {} for {c}",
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
        let record = sim.chain.houses.recent(&who)[0].clone();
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
        let record = sim.chain.houses.recent(&who)[0].clone();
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
        assert!(
            record.edge == c || record.edge == c + 1,
            "EDGE {} for {c}",
            record.edge
        );
    }
    assert!(longest > 1, "a hand of more than one roll");
    assert!(progressed, "a beacon lit or a stone laid in six hands");
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}
