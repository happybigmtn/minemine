//! Zenith's par sheet (`docs/build/par/zenith.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 105, each is proved by enumerating every run of six
//! ranks of a fresh 8-deck shoe through the chain's game (`Game::settle` on the run's twelve
//! bytes), and the seed's hands have the sheet's chances and draw only the cards the rule calls.

use mine_core::keccak256;
use mine_edge_rules::baccarat::{self, Card};
use mine_house::draw::Draws;
use mine_house::games::{self, bc, zenith, Bet, BACCARAT};
use mine_house::round;
use mine_kernel::MINE;
use std::path::PathBuf;

fn frac(s: &str) -> (u128, u128) {
    let (n, d) = s.trim().split_once('/').expect("a fraction");
    (n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

fn reduced(n: u128, d: u128) -> (u128, u128) {
    let g = gcd(n, d);
    (n / g, d / g)
}

struct Row {
    kind: u64,
    wager: String,
    pays: String,
    win: (u128, u128),
    push: (u128, u128),
    c: (u128, u128),
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/zenith.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/zenith.md");
    let body = text
        .split("<!-- par:zenith:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:zenith:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("baccarat."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                kind: c[2].parse().unwrap(),
                wager: c[3].to_string(),
                pays: c[4].to_string(),
                win: frac(c[5]),
                push: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

/// Every ordered run of six ranks of a fresh shoe with its weight, as twelve outcome bytes of
/// the hand it deals (suits all spades: no bet here reads a suit).
fn each_run(mut f: impl FnMut(&[u8], u128)) -> u128 {
    fn walk(
        k: usize,
        w: u128,
        left: &mut [u128; 13],
        ranks: &mut [u8; 6],
        total: &mut u128,
        f: &mut dyn FnMut(&[u8], u128),
    ) {
        if k == 6 {
            let h = baccarat::deal(&mut ranks.iter().map(|&rank| Card { rank, suit: 0 })).unwrap();
            f(&zenith::outcome_of(&h), w);
            *total += w;
            return;
        }
        for r in 0..13 {
            let n = left[r];
            left[r] -= 1;
            ranks[k] = r as u8 + 1;
            walk(k + 1, w * n, left, ranks, total, f);
            left[r] += 1;
        }
    }
    let mut total = 0;
    walk(0, 1, &mut [32; 13], &mut [0; 6], &mut total, &mut f);
    total
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 5);
    let game = games::game(BACCARAT).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 5);
    // A stake of 20 units makes Banker's 19:20 whole.
    let book: Vec<Bet> = cat
        .iter()
        .map(|e| Bet {
            kind: e.kind,
            amount: 20,
        })
        .collect();
    let mut back = vec![0u128; book.len()];
    let mut win = vec![0u128; book.len()];
    let mut push = vec![0u128; book.len()];
    let total = each_run(|outcome, w| {
        let r = game
            .settle(&book, outcome)
            .expect("every dealt hand settles");
        for i in 0..book.len() {
            back[i] += w * r[i];
            win[i] += w * u128::from(r[i] > 20);
            push[i] += w * u128::from(r[i] == 20);
        }
    });
    assert_eq!(total, 4_998_398_275_503_360);
    for row in &rows {
        let i = cat
            .iter()
            .position(|e| e.kind == row.kind)
            .expect("the row's bet");
        let e = &cat[i];
        assert_eq!(e.wager, row.wager);
        let pays = match e.ratio {
            Some((n, d)) => format!("{n}:{d}"),
            None => format!("{}:1", e.pays),
        };
        assert_eq!(pays, row.pays, "{}", e.label);
        assert_eq!(
            (e.edge.num, e.edge.den),
            reduced(row.c.0, row.c.1),
            "{}",
            e.label
        );
        assert_eq!(baccarat::law(e.wager).unwrap().edge, e.edge);
        assert_eq!(
            reduced(win[i], total),
            reduced(row.win.0, row.win.1),
            "{}: wins",
            e.label
        );
        assert_eq!(
            reduced(push[i], total),
            reduced(row.push.0, row.push.1),
            "{}: pushes",
            e.label
        );
        let cases = 20 * total;
        assert_eq!(
            reduced(cases - back[i], cases),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
    }
}

#[test]
fn an_outcome_names_only_a_hand_the_rule_deals() {
    let game = games::game(BACCARAT).unwrap();
    let one = [Bet {
        kind: bc::PLAYER,
        amount: MINE,
    }];
    // Every class of the worst case is a hand the rule deals.
    for o in game.outcomes() {
        assert!(game.settle(&one, &o).is_some());
    }
    // P 2 + 1 = 3 draws a 5 (8); B 4 + 2 = 6 draws against a 5? No: 6 stands against a 5.
    let ok = [2, 0, 1, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&ok).is_some());
    // The same with a third card for Banker that the rule never calls.
    let extra = [2, 0, 1, 0, 5, 0, 4, 1, 2, 1, 9, 1];
    assert!(zenith::hand_of(&extra).is_none());
    // Player standing on 7 with a third card.
    let stood = [4, 0, 3, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&stood).is_none());
    // A natural that drew.
    let natural = [4, 0, 4, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&natural).is_none());
    // Missing a third card the rule calls: P 3, B 6.
    let short = [2, 0, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&short).is_none());
    // Bad ranks, suits and lengths.
    assert!(zenith::hand_of(&[14, 0, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0]).is_none());
    assert!(zenith::hand_of(&[1, 4, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0]).is_none());
    assert!(zenith::hand_of(&ok[..11]).is_none());
    // Every hand the enumeration deals reads back as itself.
    let mut n = 0u64;
    each_run(|o, _| {
        n += 1;
        if n.is_multiple_of(97) {
            let h = zenith::hand_of(o).expect("a dealt hand");
            assert_eq!(zenith::outcome_of(&h), o);
        }
    });
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_sides() {
    let book = [
        Bet {
            kind: bc::BANKER,
            amount: 5 * MINE,
        },
        Bet {
            kind: bc::TIE,
            amount: MINE,
        },
        Bet {
            kind: bc::PLAYER_TWIN,
            amount: MINE,
        },
    ];
    let q = round::quote(BACCARAT, &book).unwrap();
    // C to the unit: each charge's exact part summed, rounded down once.
    let e = |k: u64| {
        games::catalogue(BACCARAT)
            .into_iter()
            .find(|e| e.kind == k)
            .unwrap()
            .edge
    };
    let (b, t, p) = (e(bc::BANKER), e(bc::TIE), e(bc::PLAYER_TWIN));
    // Least common denominator of the three.
    let lcm = |a: u128, b: u128| a / gcd(a, b) * b;
    let den = lcm(lcm(b.den, t.den), p.den);
    let exact_num = |a: u128, f: mine_edge_rules::law::Frac| {
        // amount × f exactly as (q, r) over f.den.
        let q = a / f.den * f.num;
        let r = a % f.den * f.num;
        (q + r / f.den, r % f.den * (den / f.den))
    };
    let (q1, r1) = exact_num(5 * MINE, b);
    let (q2, r2) = exact_num(MINE, t);
    let (q3, r3) = exact_num(MINE, p);
    assert_eq!(q.cost, q1 + q2 + q3 + (r1 + r2 + r3) / den);
    // The worst for the house: a tie with Player's twins (TIE 8, TWIN 11, BANKER pushes).
    assert_eq!(q.max_profit, 8 * MINE + 11 * MINE);
    // PLAYER and BANKER together never both win: the worst is Player's win, 1 less 1.
    let both = [
        Bet {
            kind: bc::PLAYER,
            amount: MINE,
        },
        Bet {
            kind: bc::BANKER,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(BACCARAT, &both).unwrap().max_profit, 0);
    // Banker's 19:20 on a 0.01 MINE quantum is whole: 0.13 MINE returns 0.2535.
    let banker_win = game_settle(
        &[Bet {
            kind: bc::BANKER,
            amount: 13 * MINE / 100,
        }],
        &[13, 0, 13, 1, 0, 0, 9, 0, 10, 1, 0, 0],
    );
    assert_eq!(banker_win, vec![2535 * MINE / 10_000]);
}

fn game_settle(bets: &[Bet], outcome: &[u8]) -> Vec<u128> {
    games::game(BACCARAT)
        .unwrap()
        .settle(bets, outcome)
        .unwrap()
}

#[test]
fn hands_from_the_seed_have_the_sheets_chances_and_draw_only_what_the_rule_calls() {
    let n = 100_000u64;
    let (mut winners, mut twins, mut thirds) = ([0u64; 3], [0u64; 2], 0u64);
    for i in 0..n {
        let s = keccak256(&[b"draupnir/zenith/par".as_slice(), &i.to_be_bytes()].concat());
        let mut d = Draws::new(s, i, 0);
        let o = games::game(BACCARAT).unwrap().draw(&mut d);
        let h = zenith::hand_of(&o).expect("the draw deals a hand the rule names");
        // The same seed's first cards, drawn one by one, are the hand's in the rule's order.
        let mut again = Draws::new(s, i, 0);
        let mut shown = Vec::new();
        let order: Vec<Card> = [h.player[0], h.banker[0], h.player[1], h.banker[1]]
            .into_iter()
            .chain(h.player.get(2).copied())
            .chain(h.banker.get(2).copied())
            .collect();
        for c in &order {
            assert_eq!(again.card(8, &mut shown), *c);
        }
        thirds += (order.len() - 4) as u64;
        winners[match h.winner {
            baccarat::Winner::Player => 0,
            baccarat::Winner::Banker => 1,
            baccarat::Winner::Tie => 2,
        }] += 1;
        twins[0] += u64::from(h.player[0].rank == h.player[1].rank);
        twins[1] += u64::from(h.banker[0].rank == h.banker[1].rank);
    }
    let ex = [
        0.446_246_609_343_596_83,
        0.458_597_422_632_763,
        0.095_155_968_023_640_2,
    ];
    let x: f64 = winners
        .iter()
        .zip(ex)
        .map(|(o, p)| {
            let e = p * n as f64;
            (*o as f64 - e).powi(2) / e
        })
        .sum();
    // Two degrees of freedom: the 0.1% critical value is 13.82.
    assert!(x < 13.82, "winners chi-square {x}: {winners:?}");
    for t in twins {
        let p = 31.0 / 415.0;
        let z = (t as f64 - p * n as f64) / (p * (1.0 - p) * n as f64).sqrt();
        assert!(z.abs() < 3.3, "twins z {z}");
    }
    // Some hands draw a third card and some do not.
    assert!(thirds > n / 2 && thirds < 2 * n);
}
