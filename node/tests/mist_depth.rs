//! Mist's depth bets (game 101, kinds 5 to 7; `docs/build/par/mist.md`, "The depth bets") through
//! the node, over whole rounds:
//!
//! - books holding LOW, FOOT and SUMMIT beside the engine's four are reserved their worst case,
//!   drawn from the seed of the view after their block, and settled by the rules module: every
//!   record's two cards are what anyone draws again from that seed, every return is the rule's
//!   on them, the balance moves by the net, and EDGE is the book's exact C;
//! - the record is the same four bytes, with no strike: the page stages the depth bets from the
//!   two ranks (`depth_of`);
//! - the rare outcomes, forced by searching the seeds ahead (the stand-in seeds of the test
//!   network are known before their block): FOOT on a suited tie of low cards, the book's
//!   reserved top paid in full; LOW without FOOT; SUMMIT on one king and on two; and a deal
//!   that none of them takes.

use commonware_codec::Encode as _;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::hash::{keccak256, Hash};
use mine_house::draw::Draws;
use mine_house::games::dragon_tiger::{deal_of, depth_of, Depth, DragonTiger};
use mine_house::games::{dt, DRAGON_TIGER};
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
        game: DRAGON_TIGER,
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
    let Some(Step::Done { outcome, .. }) = DragonTiger.open(bets, &mut Draws::new(seed, round, 0))
    else {
        panic!("a round of one draw")
    };
    (round, outcome)
}

/// Land a book in the next block and settle it; check everything a record must be, and return it.
fn play(sim: &mut Sim, key: &ed25519::PrivateKey, bets: &[Bet]) -> mine_house::state::Record {
    let who = account(key);
    let quote = mine_house::round::quote(DRAGON_TIGER, bets).expect("the book quotes");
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
    assert_eq!(rec.game, DRAGON_TIGER);
    // The two cards are the seed's, drawn again by anyone.
    let seed = sim.chain.seeds[&target];
    assert_eq!(seed, seed_of(sim, target));
    let Some(Step::Done { outcome, returns }) =
        DragonTiger.open(bets, &mut Draws::new(seed, round, 0))
    else {
        panic!()
    };
    assert_eq!(rec.outcome, outcome, "the seed's outcome");
    assert_eq!(rec.returns, returns, "the rule's returns");
    assert_eq!(DragonTiger.settle(bets, &rec.outcome).unwrap(), rec.returns);
    assert!(rec.strike.is_empty(), "no lightning at Mist");
    assert_eq!(
        rec.outcome.len(),
        4,
        "the record is the two cards, as it always was"
    );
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

/// What a depth bet returns on a deal, by its words in the sheet.
fn by_words(x: Depth, amount: u128, a: u8, b: u8) -> u128 {
    let won = match x {
        Depth::Low => a.max(b) <= 7,
        Depth::Foot => a.max(b) <= 3,
        Depth::Summit => a == 13 || b == 13,
    };
    let (n, d) = x.ratio();
    if won {
        amount * (n + d) / d
    } else {
        0
    }
}

#[test]
fn depth_books_play_whole_rounds_through_the_node() {
    let mut sim = sim();
    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let tenth = MINE / 10;
    // OFTEN (LEFT with LOW), the depth bets together, and every kind at once.
    let books: Vec<Vec<Bet>> = vec![
        vec![
            Bet {
                kind: dt::DRAGON,
                amount: MINE,
            },
            Bet {
                kind: dt::LOW,
                amount: MINE,
            },
        ],
        vec![
            Bet {
                kind: dt::LOW,
                amount: tenth,
            },
            Bet {
                kind: dt::FOOT,
                amount: tenth,
            },
            Bet {
                kind: dt::SUMMIT,
                amount: 3 * tenth,
            },
        ],
        (1..=7u64)
            .map(|kind| Bet {
                kind,
                amount: tenth * u128::from(kind),
            })
            .collect(),
    ];
    let scale = mine_house::round::SCALE;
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
    let mut seen = [0u32; 3];
    for i in 0..60 {
        let key = &keys[i % 4];
        let bets = &books[i % 3];
        let q = mine_house::round::quote(DRAGON_TIGER, bets).unwrap();
        assert!(!q.long);
        let rec = play(&mut sim, key, bets);
        edge[i % 4] += rec.edge;
        add(&mut exact[i % 4], &q);
        let d = deal_of(&rec.outcome).unwrap();
        let won = depth_of(&rec.outcome).unwrap();
        for (b, r) in bets.iter().zip(&rec.returns) {
            if let Some(x) = Depth::of(b.kind) {
                assert_eq!(*r, by_words(x, b.amount, d.dragon.rank, d.tiger.rank));
                assert_eq!(*r > 0, won[(b.kind - 5) as usize]);
            }
        }
        for (s, w) in seen.iter_mut().zip(won) {
            *s += u32::from(w);
        }
    }
    for a in 0..4 {
        assert_eq!(
            edge[a], exact[a].0,
            "account {a}: EDGE is its books' exact C, rounded down"
        );
    }
    // LOW comes on 29% of rounds and SUMMIT on 15%: sixty rounds see both.
    assert!(seen[0] > 0 && seen[2] > 0, "{seen:?}");
}

#[test]
fn the_rare_outcomes_forced_by_seed_search() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let tenth = MINE / 10;
    // The top book: FOOT, TIE and SUITED TIE, with LOW and LEFT riding along.
    let bets = vec![
        Bet {
            kind: dt::DRAGON,
            amount: tenth,
        },
        Bet {
            kind: dt::TIE,
            amount: tenth,
        },
        Bet {
            kind: dt::SUITED_TIE,
            amount: tenth,
        },
        Bet {
            kind: dt::LOW,
            amount: tenth,
        },
        Bet {
            kind: dt::FOOT,
            amount: tenth,
        },
        Bet {
            kind: dt::SUMMIT,
            amount: tenth,
        },
    ];
    #[derive(Debug, PartialEq, Clone, Copy)]
    enum Case {
        FootSuitedTie,
        LowNotFoot,
        OneKing,
        TwoKings,
        NoneOfThem,
    }
    let mut found = Vec::new();
    for want in [
        Case::FootSuitedTie,
        Case::LowNotFoot,
        Case::OneKing,
        Case::TwoKings,
        Case::NoneOfThem,
    ] {
        let mut searched = 0;
        loop {
            let (_, o) = predict(&sim, &bets);
            let d = deal_of(&o).unwrap();
            let (a, b) = (d.dragon.rank, d.tiger.rank);
            let hit = match want {
                Case::FootSuitedTie => a == b && a <= 3 && d.dragon.suit == d.tiger.suit,
                Case::LowNotFoot => a.max(b) <= 7 && a.max(b) > 3,
                Case::OneKing => (a == 13) != (b == 13),
                Case::TwoKings => a == 13 && b == 13,
                Case::NoneOfThem => a.max(b) > 7 && a.max(b) < 13,
            };
            if hit {
                break;
            }
            sim.block(200, vec![]);
            searched += 1;
            assert!(searched < 20_000, "no seed for {want:?}");
        }
        let (_, predicted) = predict(&sim, &bets);
        let quote = mine_house::round::quote(DRAGON_TIGER, &bets).unwrap();
        let rec = play(&mut sim, &player, &bets);
        assert_eq!(rec.outcome, predicted, "the search's seed was the round's");
        let won = depth_of(&rec.outcome).unwrap();
        let t = tenth;
        match want {
            Case::FootSuitedTie => {
                assert_eq!(won, [true, true, false]);
                // LEFT half back, TIE ×12, SUITED TIE ×51, LOW ×3.3, FOOT ×18, SUMMIT lost.
                assert_eq!(
                    rec.returns,
                    vec![t / 2, 12 * t, 51 * t, 33 * t / 10, 18 * t, 0]
                );
                // The reserved worst case, paid in full.
                let back: u128 = rec.returns.iter().sum();
                assert_eq!(back, quote.stake + quote.max_profit);
            }
            Case::LowNotFoot => {
                assert_eq!(won, [true, false, false]);
                assert_eq!(rec.returns[3], 33 * t / 10);
                assert_eq!(rec.returns[4..], [0, 0]);
            }
            Case::OneKing => {
                assert_eq!(won, [false, false, true]);
                assert_eq!(rec.returns[3..], [0, 0, 129 * t / 20]);
            }
            Case::TwoKings => {
                assert_eq!(won, [false, false, true]);
                // A tie of kings: TIE wins, LEFT half back, SUMMIT ×6.45.
                assert_eq!(rec.returns[0], t / 2);
                assert_eq!(rec.returns[1], 12 * t);
                assert_eq!(rec.returns[3..], [0, 0, 129 * t / 20]);
            }
            Case::NoneOfThem => {
                assert_eq!(won, [false, false, false]);
                assert_eq!(rec.returns[3..], [0, 0, 0]);
            }
        }
        found.push((want, searched));
    }
    eprintln!("blocks searched for each case: {found:?}");
    assert_eq!(found.len(), 5);
}
