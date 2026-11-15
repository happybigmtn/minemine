//! Mist's par sheet (`docs/build/par/mist.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 101, each is proved by enumerating all 416 × 415
//! ordered deals through the rules module itself, and the seed's deals have the sheet's chances.

use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::{self, dt, Bet, DRAGON_TIGER};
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
    pays: u128,
    wins: u128,
    ret: (u128, u128),
    c: (u128, u128),
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/mist.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/mist.md");
    let body = text
        .split("<!-- par:mist:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:mist:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("dragon-tiger."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                kind: c[2].parse().unwrap(),
                wager: c[3].to_string(),
                pays: c[4].trim_end_matches(":1").parse().unwrap(),
                wins: c[5].parse().unwrap(),
                ret: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 4, "LEFT, RIGHT, TIE, SUITED TIE");
    let game = games::game(DRAGON_TIGER).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 4);
    // Every ordered deal of two of the 416 positions of a fresh 8-deck shoe.
    let cards: Vec<[u8; 2]> = (0..416u16)
        .map(|x| {
            let c = mine_house::draw::card_at(x);
            [c.rank, c.suit]
        })
        .collect();
    for row in &rows {
        let e = cat
            .iter()
            .find(|e| e.kind == row.kind)
            .expect("the row's bet");
        assert_eq!(e.wager, row.wager);
        assert_eq!(e.pays, row.pays);
        assert_eq!((e.edge.num, e.edge.den), reduced(row.c.0, row.c.1));
        // The engine's law row says the same.
        let l = mine_edge_rules::law::law(e.wager).unwrap();
        assert_eq!(l.edge, e.edge);
        // A stake of 2 makes the half back on a tie whole.
        let (mut back, mut wins, mut cases) = (0u128, 0u128, 0u128);
        for (i, a) in cards.iter().enumerate() {
            for (j, b) in cards.iter().enumerate() {
                if i == j {
                    continue;
                }
                let r = game
                    .settle(
                        &[Bet {
                            kind: e.kind,
                            amount: 2,
                        }],
                        &[a[0], a[1], b[0], b[1]],
                    )
                    .unwrap()[0];
                back += r;
                wins += u128::from(r > 2);
                cases += 1;
            }
        }
        // Wins in 415: of 416 × 415 deals, wins / 416.
        assert_eq!(wins % 416, 0);
        assert_eq!(wins / 416, row.wins, "{}", e.label);
        assert_eq!(
            reduced(back, 2 * cases),
            reduced(row.ret.0, row.ret.1),
            "{}",
            e.label
        );
        assert_eq!(
            reduced(2 * cases - back, 2 * cases),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
    }
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_sides() {
    // LEFT 5, TIE 1, SUITED TIE 1: C = 5 × 31/830 + 43/415 + 58/415, in 10^-18 MINE, rounded down.
    let book = [
        Bet {
            kind: dt::DRAGON,
            amount: 5 * MINE,
        },
        Bet {
            kind: dt::TIE,
            amount: MINE,
        },
        Bet {
            kind: dt::SUITED_TIE,
            amount: MINE,
        },
    ];
    let q = round::quote(DRAGON_TIGER, &book).unwrap();
    let exact = 5 * MINE * 31 * 415 + MINE * 43 * 830 + MINE * 58 * 830;
    assert_eq!(q.cost, exact / (830 * 415));
    // The worst for the house: a suited tie, where TIE wins 11, SUITED TIE 50 and LEFT gives half.
    assert_eq!(q.max_profit, 11 * MINE + 50 * MINE - 5 * MINE / 2);
    // LEFT and RIGHT together never both win.
    let both = [
        Bet {
            kind: dt::DRAGON,
            amount: MINE,
        },
        Bet {
            kind: dt::TIGER,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(DRAGON_TIGER, &both).unwrap().max_profit, 0);
}

#[test]
fn deals_from_the_seed_have_the_sheets_chances() {
    // LEFT higher 192, RIGHT higher 192, a tie of two suits 24, of one suit 7, in 415.
    let n = 83_000u64;
    let mut classes = [0u64; 4];
    for i in 0..n {
        let s = keccak256(&[b"draupnir/mist/par".as_slice(), &i.to_be_bytes()].concat());
        let drawn = games::game(DRAGON_TIGER)
            .unwrap()
            .draw(&mut Draws::new(s, i, 0));
        let d = games::dragon_tiger::deal_of(&drawn).unwrap();
        classes[match d.dragon.rank.cmp(&d.tiger.rank) {
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Less => 1,
            _ if d.dragon.suit == d.tiger.suit => 3,
            _ => 2,
        }] += 1;
    }
    let per = n as f64 / 415.0;
    let x: f64 = classes
        .iter()
        .zip([192.0, 192.0, 24.0, 7.0])
        .map(|(o, e)| {
            let d = *o as f64 - e * per;
            d * d / (e * per)
        })
        .sum();
    // Three degrees of freedom: the 0.1% critical value is 16.27.
    assert!(x < 16.27, "chi-square {x}: {classes:?}");
}
