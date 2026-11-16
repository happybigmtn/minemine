//! The engine seam, through the casino's own catalogue (`docs/build/CASINO-SPEC.md`, "Testing
//! Decisions"): a book of catalogue ids settles to the engine's recorded fixtures exactly, every
//! bet's C is its par-sheet edge exactly, a book's maximum profit is the most it can win over
//! every outcome, and the draws from the chain's seed match their exact chances.

use mine_core::keccak256;
use mine_edge_rules::american_roulette::{Bet as RBet, Pocket};
use mine_edge_rules::card::Card;
use mine_edge_rules::dragon_tiger::Round as Deal;
use mine_house::draw::Draws;
use mine_house::games::{self, dt, roulette, Bet, DRAGON_TIGER, ROULETTE};
use mine_house::round::{self, SCALE};
use mine_kernel::MINE;
use serde_json::Value;
use std::path::PathBuf;

/// A cent of the engine's fixtures is 0.01 MINE here, the casino's quantum.
const CENT: u128 = MINE / 100;

fn fixtures(game: &str) -> Vec<(String, Value)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../edge-rules/vendor/fixtures")
        .join(game);
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn pocket(v: &Value) -> Pocket {
    match v["kind"].as_str().unwrap() {
        "number" => Pocket::Number(v["value"].as_u64().unwrap() as u8),
        _ => Pocket::DoubleZero,
    }
}

fn roulette_kind(v: &Value) -> u64 {
    let n = || v["value"].as_u64().unwrap() as u8;
    let bet = match v["kind"].as_str().unwrap() {
        "straight" => RBet::Straight(pocket(&v["value"])),
        "split" => {
            let a = v["value"].as_array().unwrap();
            RBet::Split([pocket(&a[0]), pocket(&a[1])])
        }
        "street" => RBet::Street(n()),
        "corner" => RBet::Corner(n()),
        "line" => RBet::Line(n()),
        "column" => RBet::Column(n()),
        "dozen" => RBet::Dozen(n()),
        "red" => RBet::Red,
        "black" => RBet::Black,
        "even" => RBet::Even,
        "odd" => RBet::Odd,
        "low" => RBet::Low,
        "high" => RBet::High,
        k => panic!("target {k} is not in these fixtures"),
    };
    roulette::roster().iter().position(|b| *b == bet).unwrap() as u64
}

#[test]
fn roulette_books_settle_to_the_engines_fixtures() {
    let mut checked = 0;
    for (name, fx) in fixtures("american-roulette") {
        let bets: Vec<Bet> = fx["bets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| Bet {
                kind: roulette_kind(&b["bet"]),
                amount: u128::from(b["stake_cents"].as_u64().unwrap()) * CENT,
            })
            .collect();
        let drawn = [pocket(&fx["round"]["number"]).index()];
        let settled = round::settle(ROULETTE, &bets, &drawn).expect("a valid book");
        assert_eq!(
            settled.returned(),
            u128::from(fx["gross_return_cents"].as_u64().unwrap()) * CENT,
            "{name}"
        );
        if let Some(per) = fx["per_bet_returns"].as_array() {
            for (got, row) in settled.returns.iter().zip(per) {
                assert_eq!(
                    *got,
                    u128::from(row["gross_cents"].as_u64().unwrap()) * CENT,
                    "{name}"
                );
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 6);
}

fn card(v: &Value) -> Card {
    Card {
        rank: v["rank"].as_u64().unwrap() as u8,
        suit: v["suit"].as_u64().unwrap() as u8,
    }
}

fn dt_round(name: &str, fx: &Value) -> usize {
    let d = Deal {
        dragon: card(&fx["round"]["dragon"]),
        tiger: card(&fx["round"]["tiger"]),
    };
    let drawn = [d.dragon.rank, d.dragon.suit, d.tiger.rank, d.tiger.suit];
    // The casino offers all four of the engine's targets (Mist adds Suited Tie), so the book is
    // the fixture's and its gross is the fixture's receipts.
    let kind = |k: &str| match k {
        "dragon" => Some(dt::DRAGON),
        "tiger" => Some(dt::TIGER),
        "tie" => Some(dt::TIE),
        "suited_tie" => Some(dt::SUITED_TIE),
        _ => None,
    };
    let book: Vec<Bet> = fx["book"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(k, v)| {
            Some(Bet {
                kind: kind(k)?,
                amount: u128::from(v.as_u64().unwrap()) * CENT,
            })
        })
        .collect();
    let settled = round::settle(DRAGON_TIGER, &book, &drawn).expect("a valid book");
    let mut rows = 0;
    match fx["receipts"].as_array() {
        Some(receipts) => {
            for r in receipts {
                let k = kind(r["bet"].as_str().unwrap()).expect("every target is offered");
                let i = book.iter().position(|b| b.kind == k).unwrap();
                assert_eq!(
                    settled.returns[i],
                    u128::from(r["gross_cents"].as_u64().unwrap()) * CENT,
                    "{name}: {k}"
                );
                rows += 1;
            }
        }
        None => {
            assert_eq!(
                settled.returned(),
                u128::from(fx["gross_cents"].as_u64().unwrap()) * CENT,
                "{name}"
            );
            rows += 1;
        }
    }
    rows
}

#[test]
fn dragon_tiger_books_settle_to_the_engines_fixtures() {
    let mut rows = 0;
    for (name, fx) in fixtures("dragon-tiger") {
        rows += dt_round(&name, &fx);
        for follow in fx["followup_rounds"].as_array().into_iter().flatten() {
            rows += dt_round(&name, follow);
        }
    }
    assert!(rows >= 8, "{rows}");
}

#[test]
fn every_bets_c_is_its_par_sheet_edge_exactly() {
    // The games of one draw, and Evermore's ladder, credit all of C at acceptance. Craps credits
    // it roll by roll, and `par_ridge.rs` proves its EDGE exact over every path. Span's C has a
    // 165-bit denominator and is credited by wide arithmetic: `par_span.rs` holds it.
    for game in games::GAMES
        .into_iter()
        .filter(|g| *g != games::CRAPS && *g != games::SPAN)
    {
        for e in games::catalogue(game) {
            for stake in [MINE / 10, MINE, 7 * MINE + MINE / 100, 1_000 * MINE] {
                let q = round::quote(
                    game,
                    &[Bet {
                        kind: e.kind,
                        amount: stake,
                    }],
                )
                .unwrap();
                // C x den = stake x num, to the 10^-18 of a unit, rounded down once.
                let whole = stake * e.edge.num / e.edge.den;
                let rest = stake * e.edge.num % e.edge.den;
                assert_eq!(q.cost, whole, "{game:?} {}", e.label);
                assert_eq!(
                    q.cost_frac,
                    rest * SCALE / e.edge.den,
                    "{game:?} {}",
                    e.label
                );
                assert_eq!(q.stake, stake);
                // The best win: `pays` to 1, or exactly its ratio where it is not a whole one
                // (Evermore's treads).
                // Equinox's bets may all be ridden by hand to the top rung, ×836.68; its struck
                // flips to the struck ladder's top, ×189.57, reserved at its largest strike, ×5.
                // A bet with lightning: its best win struck at its table's largest multiple
                // (Vane's STRUCK and STORM sides, `docs/build/par/vane.md`).
                let g = games::game(game).unwrap();
                let largest = g
                    .temper(e.kind)
                    .and_then(|t| g.tempers().get(t))
                    .map(|l| u128::from(l.largest()));
                let best = match e.ratio {
                    _ if game == games::EQUINOX && e.wager == "equinox-struck" => {
                        5 * (stake * 18_957 / 100) - stake
                    }
                    _ if game == games::EQUINOX => stake * 83_668 / 100 - stake,
                    Some((n, d)) if largest.is_some() => {
                        (stake + stake * n / d) * largest.unwrap() - stake
                    }
                    Some((n, d)) => stake * n / d,
                    None => stake * e.pays,
                };
                assert_eq!(q.max_profit, best, "{game:?} {}", e.label);
            }
        }
    }
    // The par sheets' rows: 1/19 on every Roulette target but Five's 3/38; 31/830 on the mains
    // and 43/415 on the Tie.
    let edge = |game, kind| {
        games::catalogue(game)
            .into_iter()
            .find(|e| e.kind == kind)
            .unwrap()
            .edge
    };
    let five = roulette::roster()
        .iter()
        .position(|b| *b == RBet::Five)
        .unwrap() as u64;
    assert_eq!((edge(ROULETTE, 0).num, edge(ROULETTE, 0).den), (1, 19));
    assert_eq!(
        (edge(ROULETTE, five).num, edge(ROULETTE, five).den),
        (3, 38)
    );
    assert_eq!(
        (
            edge(DRAGON_TIGER, dt::DRAGON).num,
            edge(DRAGON_TIGER, dt::DRAGON).den
        ),
        (31, 830)
    );
    assert_eq!(
        (
            edge(DRAGON_TIGER, dt::TIE).num,
            edge(DRAGON_TIGER, dt::TIE).den
        ),
        (43, 415)
    );
    assert_eq!(
        games::catalogue(ROULETTE).len(),
        159 + 38,
        "the 159 classic bets and the 38 KINDLED windows"
    );
    // The engine's four, and Mist's three depth bets (LOW, FOOT, SUMMIT).
    assert_eq!(games::catalogue(DRAGON_TIGER).len(), 4 + 3);
}

#[test]
fn a_books_maximum_profit_nets_its_bets_over_every_outcome() {
    let red = roulette::roster()
        .iter()
        .position(|b| *b == RBet::Red)
        .unwrap() as u64;
    let black = roulette::roster()
        .iter()
        .position(|b| *b == RBet::Black)
        .unwrap() as u64;
    let both = [
        Bet {
            kind: red,
            amount: MINE,
        },
        Bet {
            kind: black,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(ROULETTE, &both).unwrap().max_profit, 0);
    // Every straight-up: 36 back on 38 staked, whatever the pocket.
    let all: Vec<Bet> = (0..38)
        .map(|k| Bet {
            kind: k,
            amount: MINE,
        })
        .collect();
    assert_eq!(round::quote(ROULETTE, &all).unwrap().max_profit, 0);
    // Dragon and Tie: Dragon wins 1, a tie pays 11 on the Tie less the Dragon's half.
    let book = [
        Bet {
            kind: dt::DRAGON,
            amount: 2 * MINE,
        },
        Bet {
            kind: dt::TIE,
            amount: MINE,
        },
    ];
    assert_eq!(
        round::quote(DRAGON_TIGER, &book).unwrap().max_profit,
        10 * MINE
    );
}

#[test]
fn a_book_is_refused_whole_for_any_bad_bet() {
    let ok = Bet {
        kind: 0,
        amount: MINE,
    };
    for (game, bets, why) in [
        (ROULETTE, vec![], "house/bets"),
        (ROULETTE, vec![ok, ok], "house/bet-twice"),
        (
            ROULETTE,
            vec![
                ok,
                Bet {
                    kind: 159,
                    amount: MINE,
                },
            ],
            "house/no-such-bet",
        ),
        (
            ROULETTE,
            vec![
                ok,
                Bet {
                    kind: 1,
                    amount: MINE / 10 - CENT,
                },
            ],
            "house/stake",
        ),
        (
            ROULETTE,
            vec![Bet {
                kind: 1,
                amount: MINE + 1,
            }],
            "house/stake",
        ),
        (
            DRAGON_TIGER,
            // Kinds 5 to 7 are Mist's depth bets since lane/rules-mist; 8 is no bet.
            vec![Bet {
                kind: 8,
                amount: MINE,
            }],
            "house/no-such-bet",
        ),
        (mine_kernel::GameId(131), vec![ok], "house/no-such-game"),
    ] {
        assert_eq!(round::quote(game, &bets), Err(why));
    }
    let many: Vec<Bet> = (0..49)
        .map(|k| Bet {
            kind: k,
            amount: MINE,
        })
        .collect();
    assert_eq!(round::quote(ROULETTE, &many), Err("house/bets"));
}

fn seed(i: u64) -> mine_core::Hash {
    keccak256(&[b"draupnir/house/fairness".as_slice(), &i.to_be_bytes()].concat())
}

/// Pearson's statistic against expected counts.
fn chi_square(observed: &[u64], expected: &[f64]) -> f64 {
    observed
        .iter()
        .zip(expected)
        .map(|(o, e)| {
            let d = *o as f64 - e;
            d * d / e
        })
        .sum()
}

#[test]
fn roulette_pockets_from_the_seed_match_their_exact_chances() {
    let n = 38_000u64;
    let mut counts = [0u64; 38];
    for i in 0..n {
        let drawn = games::game(ROULETTE)
            .unwrap()
            .draw(&mut Draws::new(seed(i), i, 0));
        counts[drawn[0] as usize] += 1;
    }
    let expected = vec![n as f64 / 38.0; 38];
    // 37 degrees of freedom: the 0.1% critical value is 69.35.
    let x = chi_square(&counts, &expected);
    assert!(x < 69.35, "chi-square {x}");
}

#[test]
fn dragon_tiger_deals_from_the_seed_match_a_fresh_shoes_exact_chances() {
    // Dragon higher 192/415, Tiger higher 192/415, a tie of two suits 24/415, of one 7/415; and
    // every rank equally likely on each side.
    let n = 41_500u64;
    let (mut classes, mut ranks) = ([0u64; 4], [0u64; 13]);
    for i in 0..n {
        let drawn = games::game(DRAGON_TIGER)
            .unwrap()
            .draw(&mut Draws::new(seed(i), i, 0));
        let d = games::dragon_tiger::deal_of(&drawn).unwrap();
        let class = match d.dragon.rank.cmp(&d.tiger.rank) {
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Less => 1,
            _ if d.dragon.suit == d.tiger.suit => 3,
            _ => 2,
        };
        classes[class] += 1;
        ranks[d.dragon.rank as usize - 1] += 1;
    }
    let per = n as f64 / 415.0;
    let x = chi_square(&classes, &[192.0 * per, 192.0 * per, 24.0 * per, 7.0 * per]);
    // 3 degrees of freedom: the 0.1% critical value is 16.27.
    assert!(x < 16.27, "classes chi-square {x}");
    let x = chi_square(&ranks, &[n as f64 / 13.0; 13]);
    // 12 degrees of freedom: 32.91.
    assert!(x < 32.91, "ranks chi-square {x}");
}

#[test]
fn a_round_is_its_draw_settled_and_never_returns_over_its_quote() {
    for i in 0..2_000u64 {
        let s = seed(i);
        let (game, bets) = if i % 2 == 0 {
            let k = |j: u64| (i * 7 + j * 31) % 159;
            let mut kinds = vec![k(0), k(1), k(2)];
            kinds.sort_unstable();
            kinds.dedup();
            (
                ROULETTE,
                kinds
                    .into_iter()
                    .enumerate()
                    .map(|(j, kind)| Bet {
                        kind,
                        amount: (j as u128 + 1) * MINE / 10,
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            (
                DRAGON_TIGER,
                vec![
                    Bet {
                        kind: dt::DRAGON,
                        amount: (i as u128 % 9 + 1) * MINE / 10,
                    },
                    Bet {
                        kind: dt::TIE,
                        amount: MINE / 10,
                    },
                ],
            )
        };
        let q = round::quote(game, &bets).unwrap();
        let settled = round::play(game, i, &bets, &s).unwrap();
        let drawn = games::game(game).unwrap().draw(&mut Draws::new(s, i, 0));
        assert_eq!(settled, round::settle(game, &bets, &drawn).unwrap());
        assert!(settled.returned() <= q.stake + q.max_profit);
        assert!(q.cost <= q.stake);
        assert_eq!(q.most_stake, q.stake, "a round of one draw never raises");
    }
}

#[test]
fn a_huge_amount_is_refused_and_never_panics() {
    // CASINO-GRILL finding 2: a book's amounts are summed and multiplied checked, and no bet or
    // book may stake more than all the MINE there is.
    let biggest = u128::MAX / CENT * CENT;
    let supply = games::MOST_STAKE;
    assert_eq!(supply, 1_000_000_000 * MINE);
    for (game, kind) in [(ROULETTE, 0u64), (ROULETTE, 153), (DRAGON_TIGER, dt::TIE)] {
        for amount in [biggest, u128::MAX, supply + CENT] {
            let book = [Bet { kind, amount }];
            assert_eq!(round::quote(game, &book), Err("house/stake"), "{amount}");
            assert_eq!(round::play(game, 1, &book, &seed(1)), None);
        }
        // All the supply on one bet is a book, and its figures do not overflow.
        let q = round::quote(
            game,
            &[Bet {
                kind,
                amount: supply,
            }],
        )
        .unwrap();
        assert_eq!(q.stake, supply);
        assert!(round::play(
            game,
            1,
            &[Bet {
                kind,
                amount: supply
            }],
            &seed(1)
        )
        .is_some());
    }
    // Bets each under the bound whose sum is over it are refused whole.
    let half = supply / 2 + CENT;
    let book = [
        Bet {
            kind: 151,
            amount: half,
        },
        Bet {
            kind: 152,
            amount: half,
        },
    ];
    assert_eq!(round::quote(ROULETTE, &book), Err("house/stake"));
    let many: Vec<Bet> = (0..48)
        .map(|k| Bet {
            kind: k,
            amount: biggest,
        })
        .collect();
    assert_eq!(round::quote(ROULETTE, &many), Err("house/stake"));
}
