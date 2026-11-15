//! Vane's par sheet (`docs/build/par/vane.md`) against the chain: every row's return and exact
//! expected cost equal the catalogue of game 108 for both of its sides, each is proved by
//! enumerating all 100 marks through the rules module itself, a book earns the sum of its bets' C,
//! the worst case nets the sides, and the seed's draws land on each mark with chance 1/100.

use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::vane::{self, Side, OVER};
use mine_house::games::{self, Bet, VANE};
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
    marks: u128,
    under: String,
    over: String,
    hundredths: u128,
    chance: (u128, u128),
    ret: (u128, u128),
    c: (u128, u128),
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/vane.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/vane.md");
    let body = text
        .split("<!-- par:vane:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:vane:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| {
            l.starts_with("| ")
                && l.contains("UNDER ")
                && l[2..].starts_with(|c: char| c.is_ascii_digit())
        })
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let (whole, cents) = c[4].split_once('.').unwrap();
            Row {
                marks: c[1].parse().unwrap(),
                under: c[2].to_string(),
                over: c[3].to_string(),
                hundredths: whole.parse::<u128>().unwrap() * 100 + cents.parse::<u128>().unwrap(),
                chance: frac(c[5]),
                ret: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 97, "a side of 1 to 97 marks");
    let game = games::game(VANE).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 194, "UNDER 1 to 97 and OVER 2 to 98");
    for row in &rows {
        assert_eq!(row.hundredths, 9_800 / row.marks, "x_n = ⌊9800 / n⌋");
        assert_eq!(row.chance, (row.marks, 100));
        let t_under = row.marks as u8;
        let t_over = 99 - row.marks as u8;
        assert_eq!(row.under, format!("UNDER {t_under}"));
        assert_eq!(row.over, format!("OVER {t_over}"));
        for side in [Side::Under(t_under), Side::Over(t_over)] {
            let e = cat
                .iter()
                .find(|e| e.kind == side.kind())
                .expect("the row's bet");
            assert_eq!(e.wager, "vane");
            assert_eq!(
                (e.edge.num, e.edge.den),
                reduced(row.c.0, row.c.1),
                "{}",
                e.label
            );
            // The catalogue's payout is the return less the stake.
            assert_eq!(e.ratio, Some(reduced(row.hundredths - 100, 100)));
            assert_eq!(e.pays, (row.hundredths - 100).div_ceil(100));
            // Every mark, through the rules module: a stake of 1 MINE.
            let (mut back, mut wins) = (0u128, 0u128);
            for r in 0..100u8 {
                let got = game
                    .settle(
                        &[Bet {
                            kind: e.kind,
                            amount: MINE,
                        }],
                        &[r],
                    )
                    .unwrap()[0];
                assert!(got == 0 || got == MINE * row.hundredths / 100);
                back += got;
                wins += u128::from(got > 0);
            }
            assert_eq!(wins, row.marks, "{}", e.label);
            assert_eq!(
                reduced(back, 100 * MINE),
                reduced(row.ret.0, row.ret.1),
                "{}",
                e.label
            );
            assert_eq!(
                reduced(100 * MINE - back, 100 * MINE),
                reduced(row.c.0, row.c.1),
                "{}: C by enumeration",
                e.label
            );
            // The closed form.
            assert_eq!(
                reduced(row.c.0, row.c.1),
                reduced(200 + 9_800 % row.marks, 10_000)
            );
        }
    }
    // The bets the dial does not have.
    for kind in [0, 98, 99, 100, OVER + 1, OVER + 99, 300] {
        assert!(cat.iter().all(|e| e.kind != kind), "{kind}");
    }
    // The extremes of C.
    let most = cat
        .iter()
        .map(|e| e.edge.num * 10_000 / e.edge.den)
        .max()
        .unwrap();
    assert_eq!(most, 282, "2.82% at 86 marks");
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_sides() {
    // The sheet's example: UNDER 50 at 1, OVER 75 at 1, UNDER 25 at 5, OVER 95 at 1.
    let book = [
        Bet {
            kind: 50,
            amount: MINE,
        },
        Bet {
            kind: OVER + 75,
            amount: MINE,
        },
        Bet {
            kind: 25,
            amount: 5 * MINE,
        },
        Bet {
            kind: OVER + 95,
            amount: MINE,
        },
    ];
    let q = round::quote(VANE, &book).unwrap();
    assert_eq!(
        q.cost,
        MINE / 50 + MINE * 208 / 10_000 + 5 * MINE / 50 + MINE / 50
    );
    assert_eq!(q.cost_frac, 0);
    assert!(!q.long);
    // The best marks for the book: 96 to 99, where OVER 95 (×24.50) and OVER 75 (×4.08) both win;
    // 0 to 24, where both UNDERs win, return less.
    assert_eq!(
        q.max_profit,
        MINE * 2_450 / 100 + MINE * 408 / 100 - 8 * MINE
    );
    // UNDER 50 and OVER 49 together never both win.
    let both = [
        Bet {
            kind: 50,
            amount: MINE,
        },
        Bet {
            kind: OVER + 49,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(VANE, &both).unwrap().max_profit, 0);
    // A stake off the quantum, and a line the dial does not have, refuse the whole book.
    assert_eq!(
        round::quote(
            VANE,
            &[Bet {
                kind: 50,
                amount: MINE / 1000
            }]
        )
        .unwrap_err(),
        "house/stake"
    );
    assert_eq!(
        round::quote(
            VANE,
            &[Bet {
                kind: 98,
                amount: MINE
            }]
        )
        .unwrap_err(),
        "house/no-such-bet"
    );
}

#[test]
fn draws_from_the_seed_land_on_every_mark_with_chance_one_in_a_hundred() {
    let n = 200_000u64;
    let mut seen = [0u64; 100];
    let game = games::game(VANE).unwrap();
    for i in 0..n {
        let s = keccak256(&[b"draupnir/vane/par".as_slice(), &i.to_be_bytes()].concat());
        let drawn = game.draw(&mut Draws::new(s, i, 0));
        assert_eq!(drawn.len(), 1);
        seen[usize::from(drawn[0])] += 1;
    }
    let e = n as f64 / 100.0;
    let x: f64 = seen.iter().map(|o| (*o as f64 - e).powi(2) / e).sum();
    // 99 degrees of freedom: the 0.1% critical value is 148.23.
    assert!(x < 148.23, "chi-square {x}");
    assert_eq!(vane::hundredths(1), 9_800);
}
