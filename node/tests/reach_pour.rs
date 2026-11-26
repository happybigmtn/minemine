//! Reach (Limbo, game 106) and Pour (Sic Bo, game 107) through the node
//! (`docs/build/par/reach.md`, `docs/build/par/pour.md`): books of several bets held by the
//! kernel, drawn from the seed of the view after their block, settled by the rules modules, the
//! balance moved by exactly what came back, and the EDGE credited the book's exact C.
use commonware_codec::Encode as _;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::keccak256;
use mine_house::games::pour::{self, sb};
use mine_house::games::reach;
use mine_house::games::{POUR, REACH};
use mine_house::{Bet, HouseBet, Stage};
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
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.game, game);
        let by_rule: Vec<u128> = bets.iter().map(|b| rule(&record.outcome, b)).collect();
        assert_eq!(record.returns, by_rule, "round {i}: {:?}", record.outcome);
        // The book's exact C rounded down, or one unit more where the account's carry of the
        // remainders below 10^-18 crosses a unit.
        let staked: u128 = bets.iter().map(|b| b.amount).sum();
        let cap = mine_kernel::num::part(staked, 99);
        let (eff_cost, eff_frac) = if q.cost > cap || (q.cost == cap && q.cost_frac > 0) {
            (cap, 0)
        } else {
            (q.cost, q.cost_frac)
        };
        assert!(
            record.edge == eff_cost || (eff_frac > 0 && record.edge == eff_cost + 1),
            "round {i}: the book's capped C, {} against {eff_cost}",
            record.edge,
        );
        let after = sim.chain.kernel.accounts[&who].mine;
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

/// The bands a book at `game` sent in the next block would be drawn with, and that round's
/// outcome: the block is built and not kept, its round's seed (the view after it) taken as the
/// chain takes it.
fn next_round(sim: &Sim, key: &ed25519::PrivateKey, bets: &[Bet]) -> (u64, [u8; 32], Vec<u8>) {
    let txs = sim.sign(vec![(key, book(POUR, bets))]);
    let (_, next, out) = sim.build(200, 1, txs).expect("the block builds");
    ok(&out);
    let id = next.kernel.house.next_round - 1;
    let target = match next.houses.round(id).expect("the round is open").stage {
        Stage::Seed { target } => target,
        ref s => panic!("{s:?}"),
    };
    let seed = keccak256(&sim.seed(target).signature.encode());
    let played = mine_house::round::play(POUR, id, bets, &seed).expect("the round plays");
    (id, seed, played.outcome)
}

/// Plays one book of `bets` whose round's outcome meets `want`, found by seed search: empty
/// blocks pass, a view at a time, until the next block's round would draw it. Checks the record
/// against the rules, the seed's bands, the quote's C and the balance; gives its outcome.
fn play_until(
    sim: &mut Sim,
    key: &ed25519::PrivateKey,
    bets: &[Bet],
    want: impl Fn(&[u8]) -> bool,
    within: usize,
) -> Vec<u8> {
    let who = account(key);
    let q = mine_house::round::quote(POUR, bets).unwrap();
    for _ in 0..within {
        let (id, seed, outcome) = next_round(sim, key, bets);
        if !want(&outcome) {
            sim.check_root = false;
            sim.block(200, vec![]);
            continue;
        }
        sim.check_root = true;
        let before = sim.chain.kernel.accounts[&who].mine;
        let txs = sim.sign(vec![(key, book(POUR, bets))]);
        ok(&sim.block(200, txs));
        until_settled(sim);
        let record = sim.chain.houses.settled_records(&who)[0].clone();
        assert_eq!(record.id, id);
        assert_eq!(record.outcome, outcome, "the outcome the seed draws");
        let (dice, bands) = pour::read(&record.outcome).expect("an outcome of the game");
        let bands = bands.expect("a bright book keeps its bands");
        assert_eq!(bands, pour::bands_from_seed(&seed, id), "the seed's bands");
        let sum: u8 = dice.iter().sum();
        let by_rule: Vec<u128> = bets
            .iter()
            .map(|b| {
                let m = match pour::target(b.kind).unwrap() {
                    pour::Target::Bright(_) => pour::multiple_of(&bands, sum),
                    _ => 1,
                };
                match pour::target(b.kind).unwrap().pays_with(dice, m) {
                    Some((p, d)) => b.amount + b.amount * p / d,
                    None => 0,
                }
            })
            .collect();
        assert_eq!(record.returns, by_rule, "{:?}", record.outcome);
        assert!(record.strike.is_empty(), "bands are no lightning");
        let staked: u128 = bets.iter().map(|b| b.amount).sum();
        let cap = mine_kernel::num::part(staked, 99);
        let (eff_cost, eff_frac) = if q.cost > cap || (q.cost == cap && q.cost_frac > 0) {
            (cap, 0)
        } else {
            (q.cost, q.cost_frac)
        };
        assert!(record.edge == eff_cost || (eff_frac > 0 && record.edge == eff_cost + 1));
        let back: u128 = record.returns.iter().sum();
        assert_eq!(sim.chain.kernel.accounts[&who].mine + staked, before + back);
        assert_eq!(record.paid + record.queued, back.saturating_sub(staked));
        return record.outcome;
    }
    panic!("no such round within {within} views");
}

/// MECHANICS 3.8's bright bands through the node: a book of every BRIGHT TOTAL with SMALL and
/// TOTAL 10, whole rounds as they come, then the rare ones forced by seed search: a held total lit
/// and hit at each multiple, the ×465.5 top (4 or 17 lit at ×10), and a triple. A plain book
/// beside it keeps its three-byte record.
#[test]
fn bright_totals_play_whole_rounds_and_the_rare_bands_by_seed_search() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let mut bets: Vec<Bet> = (4..=17)
        .map(|t| Bet {
            kind: sb::bright(t),
            amount: MINE / 10,
        })
        .collect();
    bets.extend([
        Bet {
            kind: sb::SMALL,
            amount: MINE,
        },
        Bet {
            kind: sb::total(10),
            amount: MINE,
        },
    ]);
    let q = mine_house::round::quote(POUR, &bets).unwrap();
    assert!(q.long, "BRIGHT TOTAL 4 to 6 and 15 to 17 make a long shot");
    // 4 lit at x10: 46.55 back on 0.1, SMALL 2, on a stake of 3.4.
    assert_eq!(q.max_profit, MINE * 4655 / 100 + 2 * MINE - MINE * 34 / 10);
    let lit = |o: &[u8], m: u8| {
        let (d, b) = pour::read(o).unwrap();
        let sum: u8 = d.iter().sum();
        pour::BRIGHT_TOTALS.contains(&sum) && pour::multiple_of(&b.unwrap(), sum) == m
    };
    // Whole rounds as they come.
    for _ in 0..4 {
        play_until(&mut sim, &player, &bets, |_| true, 1);
    }
    // A held total lit and hit, at each multiple.
    for m in [2u8, 3, 5, 10] {
        let o = play_until(&mut sim, &player, &bets, |o| lit(o, m), 3_000);
        assert!(lit(&o, m));
    }
    // The top: 4 or 17 lit at x10.
    let o = play_until(
        &mut sim,
        &player,
        &bets,
        |o| {
            let s: u8 = o[..3].iter().sum();
            (s == 4 || s == 17) && lit(o, 10)
        },
        20_000,
    );
    let rec = sim.chain.houses.settled_records(&account(&player))[0].clone();
    let at = (rec.outcome[..3].iter().sum::<u8>() - 4) as usize;
    assert_eq!(
        rec.returns[at],
        MINE * 4655 / 100,
        "×465.5 on 0.1 MINE: {o:?}"
    );
    // A triple: SMALL loses whatever the total, and a bright total wins only on its own (2 2 2 is
    // BRIGHT TOTAL 6's), times its band.
    play_until(
        &mut sim,
        &player,
        &bets,
        |o| o[0] == o[1] && o[1] == o[2],
        2_000,
    );
    // A plain book keeps the three bytes it always had.
    let plain = &bets[14..];
    let (_, seed, outcome) = next_round(&sim, &player, plain);
    assert_eq!(outcome.len(), 3);
    let txs = sim.sign(vec![(&player, book(POUR, plain))]);
    ok(&sim.block(200, txs));
    until_settled(&mut sim);
    let rec = sim.chain.houses.settled_records(&account(&player))[0].clone();
    assert_eq!(rec.outcome, outcome);
    assert_eq!(pour::read(&rec.outcome).unwrap().1, None);
    let _ = pour::bands_from_seed(&seed, rec.id);
}
