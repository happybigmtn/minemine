//! Vane's par sheet (`docs/build/par/vane.md`) against the chain: every row's return and exact
//! expected cost equal the catalogue of game 108 for both of its sides, each is proved by
//! enumerating all 100 marks through the rules module itself, a book earns the sum of its bets' C,
//! the worst case nets the sides, and the seed's draws land on each mark with chance 1/100.
//!
//! The tempers (MECHANICS 3.9; `docs/design/LIGHTNING.md`): the STRUCK and STORM tables of the
//! sheet are the catalogue's, every row's C is proved by settling every mark under every strike of
//! its table through `round::settle_struck` and by the closed form, the 1,000x cap and the long
//! shots hold after the largest multiple, a book of all three tempers costs its bets' C through
//! every strike of both tables, and the spread (OFTEN) is three CALM rings at a third each.

#[path = "support/lightning.rs"]
mod lightning;

use lightning::q;
use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::vane::{self, Side, OVER};
use mine_house::games::vane::{Temper, SPREAD, TEMPERS};
use mine_house::games::{self, Bet, VANE};
use mine_house::round;
use mine_house::rules::{self, Lightning};
use mine_kernel::MINE;
use num_rational::BigRational;
use num_traits::{One, Zero};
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
    // The CALM table: the bets no strike touches (the tempers are proved below).
    let cat: Vec<_> = game
        .catalogue()
        .into_iter()
        .filter(|e| game.temper(e.kind).is_none())
        .collect();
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

/// A row of the STRUCK or STORM table.
struct Tempered {
    marks: u128,
    under: String,
    over: String,
    hundredths: u128,
    struck: Vec<u128>,
    chance: (u128, u128),
    ret: (u128, u128),
    c: (u128, u128),
}

fn hundredths_of(s: &str) -> u128 {
    let (whole, cents) = s.trim().split_once('.').expect("a pay to the hundredth");
    whole.parse::<u128>().unwrap() * 100 + cents.parse::<u128>().unwrap()
}

fn between<'a>(text: &'a str, name: &str) -> &'a str {
    text.split(&format!("<!-- par:vane:{name}:start -->"))
        .nth(1)
        .unwrap_or_else(|| panic!("the {name} table"))
        .split(&format!("<!-- par:vane:{name}:end -->"))
        .next()
        .unwrap()
}

fn text() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/vane.md");
    std::fs::read_to_string(&path).expect("docs/build/par/vane.md")
}

fn tempered(name: &str) -> Vec<Tempered> {
    let text = text();
    between(&text, name)
        .lines()
        .filter(|l| l.starts_with("| ") && l[2..].starts_with(|c: char| c.is_ascii_digit()))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Tempered {
                marks: c[1].parse().unwrap(),
                under: c[2].to_string(),
                over: c[3].to_string(),
                hundredths: hundredths_of(c[4]),
                struck: c[5].split(',').map(hundredths_of).collect(),
                chance: frac(c[6]),
                ret: frac(c[7]),
                c: frac(c[8]),
            }
        })
        .collect()
}

fn big(f: (u128, u128)) -> BigRational {
    q(f.0, f.1)
}

/// The 100 marks, each with chance 1/100.
fn marks() -> Vec<(Vec<u8>, BigRational)> {
    (0..100u8).map(|r| (vec![r], q(1, 100))).collect()
}

/// A strike of one table, the other table not struck.
fn only(table: usize, m: u32) -> Vec<u32> {
    let mut s = vec![1, 1];
    s[table] = m;
    s
}

#[test]
fn the_tempers_are_the_two_tables_of_the_sheet() {
    let game = games::game(VANE).unwrap();
    assert_eq!(game.tempers(), &TEMPERS[..]);
    assert_eq!(
        TEMPERS[0],
        Lightning {
            chance: (2, 25),
            multiples: &[(2, 10), (3, 6), (4, 3), (5, 1)],
        }
    );
    assert_eq!(
        TEMPERS[1],
        Lightning {
            chance: (1, 50),
            multiples: &[(5, 12), (10, 5), (25, 2), (50, 1)],
        }
    );
    // E = 1 - q + q x (the multiples' mean): 57/50 and 119/100, both ways.
    assert_eq!(lightning::mean(&TEMPERS[0]), q(57, 50));
    assert_eq!(lightning::mean(&TEMPERS[1]), q(119, 100));
    for (t, l) in TEMPERS.iter().enumerate() {
        let m = l.mean();
        assert_eq!(q(m.num, m.den), lightning::mean(l), "table {t}");
    }
    assert_eq!(rules::lightning_ok(game), Ok(()));
    // 194 CALM, 170 STRUCK, 154 STORM.
    let cat = game.catalogue();
    assert_eq!(cat.len(), 518);
    let count = |t: Option<usize>| cat.iter().filter(|e| game.temper(e.kind) == t).count();
    assert_eq!(count(None), 194);
    assert_eq!(count(Some(0)), 170);
    assert_eq!(count(Some(1)), 154);
    // Ids in order, each decoding to its temper and side.
    assert!(cat.windows(2).all(|w| w[0].kind < w[1].kind));
    for e in &cat {
        let (t, side) = vane::bet_of(e.kind).expect("a bet");
        assert_eq!(vane::kind_of(t, side), e.kind);
        assert_eq!(t.table(), game.temper(e.kind));
        assert_eq!(e.kind / 200, t as u64);
        assert_eq!(Side::of(e.kind % 200), Some(side));
    }
    // The ids that are not bets: past each temper's sides, and the gaps between them.
    for kind in [
        0, 98, 99, 100, 101, 199, 200, 286, 299, 300, 313, 399, 400, 404, 482, 499, 500, 517, 595,
        600, 601, 700,
    ] {
        assert!(cat.iter().all(|e| e.kind != kind), "{kind}");
        assert_eq!(vane::bet_of(kind), None, "{kind}");
        assert_eq!(game.temper(kind), None, "{kind}");
    }
}

#[test]
fn every_struck_and_storm_row_is_the_catalogue_and_its_enumeration_through_every_strike() {
    let game = games::game(VANE).unwrap();
    let cat = game.catalogue();
    for (temper, name, lo, hi, e_mean, word) in [
        (
            Temper::Struck,
            "struck",
            1u128,
            85u128,
            (57u128, 50u128),
            "STRUCK",
        ),
        (Temper::Storm, "storm", 5, 81, (119, 100), "STORM"),
    ] {
        let t = temper.table().unwrap();
        let table = &TEMPERS[t];
        let rows = tempered(name);
        assert_eq!(
            rows.iter().map(|r| r.marks).collect::<Vec<_>>(),
            (lo..=hi).collect::<Vec<_>>(),
            "{word}: sides of {lo} to {hi} marks"
        );
        assert_eq!(temper.sides(), lo..=hi);
        let mut bets = Vec::new();
        for row in &rows {
            let n = row.marks;
            // The pay: the calm pay over E, to the hundredth, rounded down.
            assert_eq!(
                row.hundredths,
                9_800 * e_mean.1 / (n * e_mean.0),
                "{word} {n}"
            );
            assert_eq!(row.hundredths, vane::pay(temper, n));
            assert!(row.hundredths > 100, "a win returns more than the stake");
            assert_eq!(row.chance, (n, 100));
            let struck: Vec<u128> = table
                .multiples
                .iter()
                .map(|(m, _)| row.hundredths * u128::from(*m))
                .collect();
            assert_eq!(row.struck, struck, "{word} {n}: struck pays");
            // The closed form: C = 1 - (n / 100)(h / 100) E.
            let ret = q(n, 100) * q(row.hundredths, 100) * big(e_mean);
            assert_eq!(ret, big(row.ret), "{word} {n}");
            assert_eq!(BigRational::one() - ret, big(row.c), "{word} {n}");
            assert!(big(row.c) < q(5, 100), "{word} {n}: C under 5%");
            let (tu, to) = (n as u8, 99 - n as u8);
            assert_eq!(row.under, format!("UNDER {tu} {word}"));
            assert_eq!(row.over, format!("OVER {to} {word}"));
            for side in [Side::Under(tu), Side::Over(to)] {
                let kind = vane::kind_of(temper, side);
                assert_eq!(kind, 200 * temper as u64 + side.kind());
                let e = cat.iter().find(|e| e.kind == kind).expect("the row's bet");
                assert_eq!(game.temper(kind), Some(t));
                assert_eq!(e.wager, "vane");
                assert_eq!(
                    (e.edge.num, e.edge.den),
                    reduced(row.c.0, row.c.1),
                    "{}",
                    e.label
                );
                assert_eq!(e.ratio, Some(reduced(row.hundredths - 100, 100)));
                assert_eq!(e.pays, (row.hundredths - 100).div_ceil(100));
                assert!(e.label.contains(&word.to_lowercase()), "{}", e.label);
                bets.push((Bet { kind, amount: MINE }, side, row.hundredths, big(row.c)));
            }
        }
        // Every mark under every strike of the bet's table, through the function the chain pays
        // by, in books of up to 48 bets (each bet's return is its own): C by enumeration.
        for chunk in bets.chunks(48) {
            let book: Vec<Bet> = chunk.iter().map(|b| b.0).collect();
            let mut back = vec![BigRational::zero(); book.len()];
            for r in 0..100u8 {
                for (m, pm) in lightning::strike_law(table) {
                    let s = round::settle_struck(game, &book, &[r], &only(t, m)).unwrap();
                    for (i, (_, side, h, _)) in chunk.iter().enumerate() {
                        let want = if side.wins(r) {
                            MINE * h / 100 * u128::from(m)
                        } else {
                            0
                        };
                        assert_eq!(s.returns[i], want, "{word} {side:?} at {r} struck {m}");
                        back[i] += q(1, 100) * pm.clone() * q(s.returns[i], 1);
                    }
                    // The other table's strike never moves it.
                    let other = round::settle_struck(game, &book, &[r], &only(1 - t, 50)).unwrap();
                    let calm = round::settle_struck(game, &book, &[r], &[1, 1]).unwrap();
                    assert_eq!(other.returns, calm.returns);
                }
            }
            for (i, (_, side, _, c)) in chunk.iter().enumerate() {
                assert_eq!(
                    q(MINE, 1) - back[i].clone(),
                    c.clone() * q(MINE, 1),
                    "{word} {side:?}: C by enumeration"
                );
            }
        }
    }
    // The extremes of C in each temper.
    let tempered_c = |t: usize| -> Vec<(u128, u128)> {
        cat.iter()
            .filter(|e| game.temper(e.kind) == Some(t))
            .map(|e| (e.edge.num, e.edge.den))
            .collect()
    };
    let most = |v: Vec<(u128, u128)>| v.into_iter().map(|(n, d)| q(n, d)).max().unwrap();
    let least = |v: Vec<(u128, u128)>| v.into_iter().map(|(n, d)| q(n, d)).min().unwrap();
    assert_eq!(most(tempered_c(0)), q(869, 31_250), "2.7808% at 82 marks");
    assert_eq!(
        least(tempered_c(0)),
        q(2_507, 125_000),
        "2.0056% at 1, 2 and 4 marks"
    );
    assert_eq!(most(tempered_c(1)), q(181, 6_250), "2.8960% at 80 marks");
    assert_eq!(
        least(tempered_c(1)),
        q(4_007, 200_000),
        "2.0035% at 5 marks"
    );
}

#[test]
fn the_cap_and_the_long_shots_hold_after_the_largest_multiple() {
    let game = games::game(VANE).unwrap();
    for e in game.catalogue() {
        let (temper, side) = vane::bet_of(e.kind).unwrap();
        let n = side.marks();
        let top = match temper.table() {
            Some(t) => rules::top_struck(e.pays, &TEMPERS[t]),
            None => e.pays + 1,
        };
        assert!(top <= 1_000, "{}: {top}", e.label);
        let long = match temper {
            Temper::Calm => false,
            Temper::Struck => n <= 4,
            Temper::Storm => n <= 40,
        };
        let quote = round::quote(
            VANE,
            &[Bet {
                kind: e.kind,
                amount: MINE,
            }],
        )
        .unwrap();
        assert_eq!(quote.long, long, "{}", e.label);
        // The struck worst case: the win at the table's largest multiple.
        let largest = temper
            .table()
            .map_or(1, |t| u128::from(TEMPERS[t].largest()));
        assert_eq!(
            quote.max_profit,
            MINE * vane::pay(temper, n) / 100 * largest - MINE,
            "{}",
            e.label
        );
        assert_eq!((quote.cost, quote.cost_frac), {
            let c = vane::cost(temper, n);
            (MINE * c.num / c.den, 0)
        });
    }
    // The longest STORM line: 5 marks at ×16.47, ×823.50 at ×50, a long shot inside the cap.
    let top = round::quote(
        VANE,
        &[Bet {
            kind: vane::kind_of(Temper::Storm, Side::Under(5)),
            amount: MINE,
        }],
    )
    .unwrap();
    assert_eq!(top.max_profit, MINE * 82_350 / 100 - MINE);
    assert!(top.long);
    // A side of 4 marks would pay ×20.58: ×1,029 at ×50, past the cap, so STORM has none.
    assert_eq!(9_800 * 100 / (4 * 119), 2_058);
    assert_eq!(
        rules::top_struck((2_058u128 - 100).div_ceil(100), &TEMPERS[1]),
        1_050
    );
    assert_eq!(
        round::quote(
            VANE,
            &[Bet {
                kind: 404,
                amount: MINE
            }]
        )
        .unwrap_err(),
        "house/no-such-bet"
    );
    // STORM at 41 marks: ×2.00, ×100 at ×50: not above 100, not a long shot; at 40, ×2.05.
    for (n, long) in [(40u8, true), (41, false)] {
        let quote = round::quote(
            VANE,
            &[Bet {
                kind: vane::kind_of(Temper::Storm, Side::Under(n)),
                amount: MINE,
            }],
        )
        .unwrap();
        assert_eq!(quote.long, long, "{n}");
    }
}

#[test]
fn a_book_of_three_tempers_costs_its_bets_c_through_every_strike_of_both_tables() {
    let game = games::game(VANE).unwrap();
    // CALM UNDER 50 (×1.96), STRUCK OVER 49 (×1.71), STORM UNDER 50 (×1.64), 1 MINE each.
    let book = [
        Bet {
            kind: 50,
            amount: MINE,
        },
        Bet {
            kind: vane::kind_of(Temper::Struck, Side::Over(49)),
            amount: MINE,
        },
        Bet {
            kind: vane::kind_of(Temper::Storm, Side::Under(50)),
            amount: MINE,
        },
    ];
    assert_eq!(book[1].kind, 349);
    assert_eq!(book[2].kind, 450);
    let c = q(1, 50) + q(253, 10_000) + q(121, 5_000);
    // 100 marks x 5 x 5 strikes, through `round::settle_struck`; and the closed form.
    assert_eq!(
        lightning::expected_cost(game, &book, &marks()),
        c.clone() * q(MINE, 1)
    );
    assert_eq!(
        lightning::expected_cost_closed(game, &book, &marks()),
        c * q(MINE, 1)
    );
    let quote = round::quote(VANE, &book).unwrap();
    assert_eq!(
        quote.cost,
        MINE / 50 + MINE * 253 / 10_000 + MINE * 121 / 5_000
    );
    assert_eq!(quote.cost_frac, 0);
    assert!(!quote.long);
    // Marks 0 to 49: ×1.96 and ×1.64 x 50, less the three staked.
    assert_eq!(
        quote.max_profit,
        MINE * 196 / 100 + MINE * 164 / 100 * 50 - 3 * MINE
    );
    // No outcome under any strike returns more than that.
    for r in 0..100u8 {
        for (strike, _) in lightning::strikes(game) {
            let s = round::settle_struck(game, &book, &[r], &strike).unwrap();
            assert!(s.returned() <= quote.stake + quote.max_profit);
        }
    }
    // A struck round on mark 20 at ×4 and ×25: the STRUCK bet lost and is not helped; the
    // STORM bet returns 25 x ×1.64; the CALM bet its ×1.96.
    let s = round::settle_struck(game, &book, &[20], &[4, 25]).unwrap();
    assert_eq!(s.returns, vec![MINE * 196 / 100, 0, MINE * 164 / 100 * 25]);
    // UNDER 50 and OVER 49 of one temper never both win: the worst case nets them.
    let both = [
        Bet {
            kind: vane::kind_of(Temper::Struck, Side::Under(50)),
            amount: MINE,
        },
        Bet {
            kind: vane::kind_of(Temper::Struck, Side::Over(49)),
            amount: MINE,
        },
    ];
    assert_eq!(
        round::quote(VANE, &both).unwrap().max_profit,
        MINE * 171 / 100 * 5 - 2 * MINE
    );
}

#[test]
fn the_spread_is_three_calm_rings_at_a_third_of_the_stake_each() {
    let game = games::game(VANE).unwrap();
    assert_eq!(SPREAD, [OVER + 24, OVER + 49, OVER + 74]);
    let book = vane::spread(3 * MINE).unwrap();
    assert_eq!(
        book.iter().map(|b| (b.kind, b.amount)).collect::<Vec<_>>(),
        SPREAD.iter().map(|k| (*k, MINE)).collect::<Vec<_>>()
    );
    assert!(
        book.iter().all(|b| game.temper(b.kind).is_none()),
        "all CALM"
    );
    // A third must be a whole number of 0.01 MINE from 0.1 MINE.
    assert!(vane::spread(3 * MINE / 10).is_some());
    for stake in [MINE, 27 * MINE / 100, 31 * MINE / 100, 0] {
        assert_eq!(vane::spread(stake), None, "{stake}");
    }
    // Four runs of 25 marks: nothing, 13/30, 163/150 and 359/150 of the stake.
    let mut runs = std::collections::BTreeMap::new();
    for r in 0..100u8 {
        let s = round::settle(VANE, &book, &[r]).unwrap();
        let back = q(s.returned(), 3 * MINE);
        *runs.entry(back).or_insert(0u32) += 1;
        // No strike of either table moves it.
        for (strike, _) in lightning::strikes(game) {
            assert_eq!(round::settle_struck(game, &book, &[r], &strike).unwrap(), s);
        }
    }
    assert_eq!(
        runs.into_iter().collect::<Vec<_>>(),
        vec![
            (q(0, 1), 25),
            (q(13, 30), 25),
            (q(163, 150), 25),
            (q(359, 150), 25)
        ]
    );
    // C: the sheet's row, by enumeration through every strike, and the quote's.
    let text = text();
    let row = between(&text, "spread")
        .lines()
        .find(|l| l.starts_with("| OFTEN"))
        .expect("the spread's row");
    let c = frac(row.split('|').map(str::trim).nth(3).unwrap());
    assert_eq!(c, (13, 600));
    assert_eq!(lightning::per_unit(game, &book, &marks()), q(13, 600));
    let quote = round::quote(VANE, &book).unwrap();
    assert_eq!(quote.cost, 3 * MINE * 13 / 600);
    assert_eq!(quote.cost_frac, 0);
    assert_eq!(quote.max_profit, MINE * (130 + 196 + 392) / 100 - 3 * MINE);
}

/// The tuning table's spread per round at the 50 line (MECHANICS 5): the standard deviation of
/// one round's return, in stakes, 0.98 CALM, 1.17 STRUCK and 2.55 STORM, to the hundredth.
#[test]
fn the_spread_per_round_at_the_fifty_line_is_the_tuning_tables() {
    let game = games::game(VANE).unwrap();
    for (temper, sd) in [
        (Temper::Calm, 98u128),
        (Temper::Struck, 117),
        (Temper::Storm, 255),
    ] {
        let book = [Bet {
            kind: vane::kind_of(temper, Side::Under(50)),
            amount: MINE,
        }];
        let (mut m1, mut m2) = (BigRational::zero(), BigRational::zero());
        for r in 0..100u8 {
            for (strike, p) in lightning::strikes(game) {
                let x = q(
                    round::settle_struck(game, &book, &[r], &strike)
                        .unwrap()
                        .returned(),
                    MINE,
                );
                m1 += q(1, 100) * p.clone() * x.clone();
                m2 += q(1, 100) * p * x.clone() * x;
            }
        }
        let var = m2 - m1.clone() * m1;
        // sd - 0.005 <= sigma < sd + 0.005
        let lo = q(2 * sd - 1, 200);
        let hi = q(2 * sd + 1, 200);
        assert!(
            lo.clone() * lo <= var && var < hi.clone() * hi,
            "{temper:?}"
        );
    }
}
