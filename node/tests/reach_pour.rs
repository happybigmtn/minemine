//! Reach (Limbo, game 106) and Pour (Sic Bo, game 107) through the node
//! (`docs/build/par/reach.md`, `docs/build/par/pour.md`): books of several bets held by the
//! kernel, drawn from the seed of the view after their block, settled by the rules modules, the
//! balance moved by exactly what came back, and the EDGE credited the book's exact C.
use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::pour::{self, sb};
use mine_house::games::reach;
use mine_house::games::{POUR, REACH};
use mine_house::{Bet, HouseBet};
use mine_kernel::{AccountId, GameId, MINE};
use mine_node::{
    exec::Outcome,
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

fn book(game: GameId, bets: &[Bet]) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game,
        bets: bets.to_vec(),
    })
}

fn ok(outcome: &Outcome) {
    for r in &outcome.receipts {
        assert!(r.ok, "refused: {}", r.why);
    }
}

fn until_settled(sim: &mut Sim) {
    for _ in 0..5 {
        if sim.chain.houses.rounds().count() == 0 {
            return;
        }
        sim.block(200, vec![]);
    }
    assert_eq!(sim.chain.houses.rounds().count(), 0, "the round settled");
}

/// Plays `rounds` books of `bets` and checks each record against the rules and the quote.
fn play(
    game: GameId,
    bets: &[Bet],
    rounds: usize,
    rule: impl Fn(&[u8], &Bet) -> u128,
) -> Vec<Vec<u8>> {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    let q = mine_house::round::quote(game, bets).unwrap();
    let mut seen = Vec::new();
    for i in 0..rounds {
        let before = sim.chain.kernel.accounts[&who].mine;
        let txs = sim.sign(vec![(&player, book(game, bets))]);
        ok(&sim.block(200, txs));
        until_settled(&mut sim);
        let record = sim.chain.houses.recent(&who)[0].clone();
        assert_eq!(record.game, game);
        let by_rule: Vec<u128> = bets.iter().map(|b| rule(&record.outcome, b)).collect();
        assert_eq!(record.returns, by_rule, "round {i}: {:?}", record.outcome);
        // The book's exact C rounded down, or one unit more where the account's carry of the
        // remainders below 10^-18 crosses a unit.
        assert!(
            record.edge == q.cost || (q.cost_frac > 0 && record.edge == q.cost + 1),
            "round {i}: the book's exact C, {} against {}",
            record.edge,
            q.cost
        );
        let after = sim.chain.kernel.accounts[&who].mine;
        let staked: u128 = bets.iter().map(|b| b.amount).sum();
        let back: u128 = record.returns.iter().sum();
        assert_eq!(
            after + staked,
            before + back,
            "round {i}: the balance moved by the net"
        );
        seen.push(record.outcome.clone());
    }
    seen
}

#[test]
fn a_reach_book_of_four_islands_settles_on_one_bridge() {
    let bets = [
        Bet {
            kind: 150,
            amount: MINE,
        },
        Bet {
            kind: 200,
            amount: MINE,
        },
        Bet {
            kind: 1_000,
            amount: MINE,
        },
        Bet {
            kind: 10_000,
            amount: MINE / 10,
        },
    ];
    let seen = play(REACH, &bets, 6, |o, b| {
        let r = reach::reach_of(o).expect("a reach the game draws");
        if u64::from(r) >= b.kind {
            b.amount * u128::from(b.kind) / 100
        } else {
            0
        }
    });
    assert!(seen.iter().all(|o| o.len() == 4));
}

#[test]
fn a_pour_book_settles_every_bet_on_three_basins() {
    let bets = [
        Bet {
            kind: sb::SMALL,
            amount: MINE,
        },
        Bet {
            kind: sb::total(10),
            amount: MINE,
        },
        Bet {
            kind: sb::one(3),
            amount: MINE,
        },
        Bet {
            kind: sb::ANY_TRIPLE,
            amount: MINE / 10,
        },
    ];
    let seen = play(POUR, &bets, 6, |o, b| {
        let d = pour::dice_of(o).expect("three levels");
        match pour::target(b.kind).unwrap().pays_on(d) {
            Some((p, q)) => b.amount + b.amount * p / q,
            None => 0,
        }
    });
    assert!(seen.iter().all(|o| o.len() == 3));
}
