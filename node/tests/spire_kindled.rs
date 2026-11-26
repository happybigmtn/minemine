//! Spire's kindled windows (game 100, kinds 200 to 237; `docs/build/par/spire.md`, "Kindled
//! windows") through the node, over whole rounds:
//!
//! - books holding KINDLED bets beside classic ones are reserved their worst case (the window at
//!   ×500) as long shots, drawn from the seed of the view after their block, and settled by the
//!   rules module: every record's pocket and kindling are what anyone draws again from that seed,
//!   every return is the rule's on it, the balance moves by the net, and EDGE is the book's C;
//! - a book of classic bets alone keeps its one-byte record, the pocket;
//! - the rare outcomes, forced by searching the seeds ahead (the stand-in seeds of the test
//!   network are known before their block): a KINDLED window hit plain (×30.5), hit kindled, hit
//!   kindled at ×500, and kindled at ×500 but missed.

use commonware_codec::Encode as _;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::hash::{keccak256, Hash};
use mine_house::draw::Draws;
use mine_house::games::roulette::{kindled, Roulette, KINDLED, KINDLED_OUTCOME};
use mine_house::games::ROULETTE;
use mine_house::rules::{Game, Step};
use mine_house::{Bet, HouseBet, Stage};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};
use mine_table::SeedId;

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

fn book(bets: &[Bet]) -> Call {
    Call::HouseBet(HouseBet {
        game: ROULETTE,
        bets: bets.to_vec(),
        hand: None,
    })
}

fn settle_all(sim: &mut Sim) {
    for _ in 0..6 {
        if sim.chain.houses.rounds().count() == 0 {
            return;
        }
        sim.block(200, vec![]);
    }
    assert_eq!(sim.chain.houses.rounds().count(), 0, "every round settled");
}

/// A seed's word, as the chain keeps it.
fn seed_of(sim: &Sim, id: SeedId) -> Hash {
    keccak256(&sim.seed(id).signature.encode())
}

/// The seed a book landing in the next block will wait for: the view after that block's.
fn next_target(sim: &Sim) -> SeedId {
    SeedId {
        term: sim.chain.head.term,
        view: sim.chain.head.view + 2,
    }
}

/// What a book landing in the next block would draw, if its seed is `next_target`.
fn predict(sim: &Sim, bets: &[Bet]) -> (u64, Vec<u8>) {
    let round = sim.chain.kernel.house.next_round;
    let seed = seed_of(sim, next_target(sim));
    let Some(Step::Done { outcome, .. }) = Roulette.open(bets, &mut Draws::new(seed, round, 0))
    else {
        panic!("a round of one draw")
    };
    (round, outcome)
}

/// Land a book in the next block and settle it; check everything a record must be, and return it.
fn play(sim: &mut Sim, key: &ed25519::PrivateKey, bets: &[Bet]) -> mine_house::state::Record {
    let who = account(key);
    let quote = mine_house::round::quote(ROULETTE, bets).expect("the book quotes");
    let before = sim.chain.kernel.accounts[&who].mine;
    let round = sim.chain.kernel.house.next_round;
    let txs = sim.sign(vec![(key, book(bets))]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "refused: {}", out.receipts[0].why);
    let target = match sim.chain.houses.round(round).expect("open").stage {
        Stage::Seed { target } => target,
        s => panic!("{s:?}"),
    };
    let k = sim.chain.kernel.house_rounds[&round];
    assert_eq!(k.max_profit, quote.max_profit, "the worst case reserved");
    settle_all(sim);
    let rec = sim.chain.houses.settled_records(&who)[0].clone();
    assert_eq!(rec.id, round);
    assert_eq!(rec.game, ROULETTE);
    // The pocket and the kindling are the seed's, drawn again by anyone.
    let seed = sim.chain.seeds[&target];
    assert_eq!(seed, seed_of(sim, target));
    let Some(Step::Done { outcome, returns }) =
        Roulette.open(bets, &mut Draws::new(seed, round, 0))
    else {
        panic!()
    };
    assert_eq!(rec.outcome, outcome, "the seed's outcome");
    assert_eq!(rec.returns, returns, "the rule's returns");
    assert_eq!(Roulette.settle(bets, &rec.outcome).unwrap(), rec.returns);
    assert!(rec.strike.is_empty(), "no lightning at Spire");
    let back: u128 = rec.returns.iter().sum();
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - quote.stake + back,
        "the balance moves by the net"
    );
    // EDGE is the book's exact C rounded down, or one unit more where the account's carry of
    // the remainders below 10^-18 crosses a unit (the sums are checked whole in the test).
    let cap = mine_kernel::num::part(quote.stake, 99);
    let (eff_cost, eff_frac) = if quote.cost > cap || (quote.cost == cap && quote.cost_frac > 0) {
        (cap, 0)
    } else {
        (quote.cost, quote.cost_frac)
    };
    assert!(
        rec.edge == eff_cost || (eff_frac > 0 && rec.edge == eff_cost + 1),
        "EDGE is the book's capped C: {} against {eff_cost}",
        rec.edge,
    );
    rec
}

#[test]
fn kindled_books_play_whole_rounds_through_the_node() {
    let mut sim = sim();
    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let tenth = MINE / 10;
    // Six windows kindled-held, a plain straight on one of them, LIGHT, and a dozen.
    let mixed: Vec<Bet> = [0u64, 7, 17, 22, 31, 37]
        .iter()
        .map(|n| Bet {
            kind: KINDLED + n,
            amount: tenth,
        })
        .chain([
            Bet {
                kind: 17,
                amount: tenth,
            },
            Bet {
                kind: 153,
                amount: MINE,
            },
            Bet {
                kind: 148,
                amount: MINE,
            },
        ])
        .collect();
    let quote = mine_house::round::quote(ROULETTE, &mixed).unwrap();
    assert!(quote.long, "a book holding a KINDLED bet is a long shot");
    let classic = [
        Bet {
            kind: 17,
            amount: MINE,
        },
        Bet {
            kind: 153,
            amount: MINE,
        },
    ];
    assert!(!mine_house::round::quote(ROULETTE, &classic).unwrap().long);
    let cq = mine_house::round::quote(ROULETTE, &classic).unwrap();
    let scale = mine_house::round::SCALE;
    // Per account: the EDGE its records carry, and the exact C of its books.
    let mut edge = [0u128; 4];
    let mut exact = [(0u128, 0u128); 4];
    let add = |e: &mut (u128, u128), q: &mine_house::Quote| {
        let cap = mine_kernel::num::part(q.stake, 99);
        let (eff_cost, eff_frac) = if q.cost > cap || (q.cost == cap && q.cost_frac > 0) {
            (cap, 0)
        } else {
            (q.cost, q.cost_frac)
        };
        let f = e.1 + eff_frac;
        *e = (e.0 + eff_cost + f / scale, f % scale);
    };
    let (mut rounds, mut kindled_one) = (0, 0);
    for i in 0..40 {
        let key = &keys[i % 4];
        let rec = play(&mut sim, key, &mixed);
        edge[i % 4] += rec.edge;
        add(&mut exact[i % 4], &quote);
        assert_eq!(rec.outcome.len(), KINDLED_OUTCOME);
        let (pocket, Some(k)) = kindled(&rec.outcome).unwrap() else {
            panic!("a kindled book's record carries its kindling")
        };
        let held = |n: u8| [0u8, 7, 17, 22, 31, 37].contains(&n);
        if k.iter().any(|(w, _)| held(*w)) {
            kindled_one += 1;
        }
        // A held window that comes up returns its x30.5 or its multiple, the rest nothing.
        for (b, r) in mixed.iter().zip(&rec.returns).take(6) {
            let n = (b.kind - KINDLED) as u8;
            let m = k.iter().find(|(w, _)| *w == n).map(|x| u128::from(x.1));
            let by_rule = match (n == pocket, m) {
                (false, _) => 0,
                (true, None) => b.amount * 61 / 2,
                (true, Some(m)) => b.amount * m,
            };
            assert_eq!(*r, by_rule);
        }
        assert!(held(pocket) || rec.returns[..6].iter().all(|r| *r == 0));
        rounds += 1;
        // A classic book: one byte, the pocket, as it always was.
        let rec = play(&mut sim, key, &classic);
        edge[i % 4] += rec.edge;
        add(&mut exact[i % 4], &cq);
        assert_eq!(rec.outcome.len(), 1);
        assert!(rec.outcome[0] < 38);
        rounds += 1;
    }
    assert_eq!(rounds, 80);
    for a in 0..4 {
        assert_eq!(
            edge[a], exact[a].0,
            "account {a}: EDGE is its books' exact C, rounded down"
        );
    }
    assert!(kindled_one > 0, "no held window kindled in 40 rounds");
}

#[test]
fn the_rare_outcomes_forced_by_seed_search() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let probe = [Bet {
        kind: KINDLED,
        amount: MINE / 10,
    }];
    // Which case a seed gives the KINDLED bet on `n`.
    #[derive(Debug, PartialEq, Clone, Copy)]
    enum Case {
        Plain,
        Kindled,
        At500,
        MissedAt500,
    }
    let mut found = Vec::new();
    for want in [Case::Plain, Case::Kindled, Case::At500, Case::MissedAt500] {
        let mut searched = 0;
        let window = loop {
            let (_, o) = predict(&sim, &probe);
            let (pocket, Some(k)) = kindled(&o).unwrap() else {
                panic!()
            };
            let at = |n: u8| k.iter().find(|(w, _)| *w == n).map(|x| x.1);
            let pick = match want {
                Case::Plain => (at(pocket).is_none()).then_some(pocket),
                Case::Kindled => at(pocket).filter(|m| *m < 500).map(|_| pocket),
                Case::At500 => (at(pocket) == Some(500)).then_some(pocket),
                Case::MissedAt500 => k
                    .iter()
                    .find(|(w, m)| *m == 500 && *w != pocket)
                    .map(|x| x.0),
            };
            if let Some(n) = pick {
                break n;
            }
            // Not this seed: let a block go by and look at the next.
            sim.block(200, vec![]);
            searched += 1;
            assert!(searched < 20_000, "no seed for {want:?}");
        };
        let stake = MINE / 10;
        let bets = [
            Bet {
                kind: KINDLED + u64::from(window),
                amount: stake,
            },
            // A classic straight on the same window rides along at its 35 to 1.
            Bet {
                kind: u64::from(window),
                amount: stake,
            },
        ];
        let (_, predicted) = predict(&sim, &bets);
        let rec = play(&mut sim, &player, &bets);
        assert_eq!(rec.outcome, predicted, "the search's seed was the round's");
        let (pocket, k) = kindled(&rec.outcome).unwrap();
        let k = k.unwrap();
        let m = k.iter().find(|(w, _)| *w == window).map(|x| x.1);
        match want {
            Case::Plain => {
                assert_eq!(pocket, window);
                assert_eq!(m, None);
                assert_eq!(rec.returns, vec![stake * 61 / 2, stake * 36]);
            }
            Case::Kindled => {
                assert_eq!(pocket, window);
                let m = m.unwrap();
                assert!(m < 500);
                assert_eq!(rec.returns, vec![stake * u128::from(m), stake * 36]);
            }
            Case::At500 => {
                assert_eq!(pocket, window);
                assert_eq!(m, Some(500));
                assert_eq!(rec.returns, vec![stake * 500, stake * 36]);
            }
            Case::MissedAt500 => {
                assert_ne!(pocket, window);
                assert_eq!(m, Some(500));
                assert_eq!(rec.returns, vec![0, 0]);
            }
        }
        found.push((want, searched));
    }
    eprintln!("blocks searched for each case: {found:?}");
    assert_eq!(found.len(), 4);
}
