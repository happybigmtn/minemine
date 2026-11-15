//! Pour's par sheet (`docs/build/par/pour.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 109, each is proved by enumerating all 216 ordered
//! pours through the rules module itself, each row's law (served to the page) is the
//! enumeration's outcome by outcome, and the seed's pours have the sheet's chances.

use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::pour::{self, sb, target};
use mine_house::games::{self, Bet, POUR};
use mine_house::round;
use mine_kernel::MINE;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

fn reduced(n: u128, d: u128) -> (u128, u128) {
    let g = gcd(n, d).max(1);
    (n / g, d / g)
}

fn frac(s: &str) -> (u128, u128) {
    let (n, d) = s.trim().split_once('/').expect("a fraction");
    reduced(n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

struct Row {
    kinds: Vec<u64>,
    wager: String,
    wins: u128,
    ret: (u128, u128),
    c: (u128, u128),
    pays: String,
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/pour.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/pour.md");
    let body = text
        .split("<!-- par:pour:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:pour:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("pour."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let kinds = match c[2].split_once('-') {
                Some((a, b)) => (a.parse().unwrap()..=b.parse().unwrap()).collect(),
                None => vec![c[2].parse().unwrap()],
            };
            Row {
                kinds,
                wager: c[3].to_string(),
                pays: c[4].to_string(),
                wins: c[5].parse().unwrap(),
                ret: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

fn pours() -> Vec<[u8; 3]> {
    let mut out = Vec::with_capacity(216);
    for a in 1..=6 {
        for b in 1..=6 {
            for c in 1..=6 {
                out.push([a, b, c]);
            }
        }
    }
    out
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 22);
    let game = games::game(POUR).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 37);
    let covered: Vec<u64> = rows.iter().flat_map(|r| r.kinds.clone()).collect();
    assert_eq!(
        covered,
        cat.iter().map(|e| e.kind).collect::<Vec<_>>(),
        "every bet has its row"
    );
    // A stake of 2 makes TOTAL 10's and 11's 13:2 whole.
    let stake = 2u128;
    for row in &rows {
        for &kind in &row.kinds {
            let e = cat.iter().find(|e| e.kind == kind).expect("the row's bet");
            assert_eq!(e.wager, row.wager);
            assert_eq!((e.edge.num, e.edge.den), row.c, "{}", e.label);
            let (p, q) = target(kind).unwrap().best();
            let shown = if q == 1 {
                format!("{p}:1")
            } else {
                format!("{p}:{q}")
            };
            assert!(
                row.pays.starts_with(&shown) || row.pays.contains(&format!("{p}:1 three")),
                "{}: {} / {}",
                e.label,
                row.pays,
                shown
            );
            assert_eq!(e.ratio, (q != 1).then_some((p, q)));
            assert_eq!(e.pays, p.div_ceil(q));
            // Every ordered pour, through the rules module.
            let mut back = 0u128;
            let mut wins = 0u128;
            let mut law: BTreeMap<(i128, u128), u128> = BTreeMap::new();
            for d in pours() {
                let r = game
                    .settle(
                        &[Bet {
                            kind,
                            amount: stake,
                        }],
                        &d,
                    )
                    .unwrap()[0];
                back += r;
                wins += u128::from(r > stake);
                // Net per unit, reduced, as the law states it.
                let (n, dd) = if r >= stake {
                    let (n, dd) = reduced(r - stake, stake);
                    (n as i128, dd)
                } else {
                    (-1, 1)
                };
                *law.entry((n, dd)).or_default() += 1;
            }
            assert_eq!(wins, row.wins, "{}", e.label);
            assert_eq!(reduced(back, stake * 216), row.ret, "{}", e.label);
            assert_eq!(
                reduced(stake * 216 - back, stake * 216),
                row.c,
                "{}: C by enumeration",
                e.label
            );
            // The law the catalogue serves, outcome by outcome.
            let l = pour::law(e.wager).unwrap();
            assert_eq!(l.edge, e.edge);
            let mut sum = (0u128, 1u128);
            for (pr, net) in l.outcomes {
                let ways = law.get(&(net.num, net.den)).copied().unwrap_or(0);
                assert_eq!(
                    reduced(ways, 216),
                    (pr.num, pr.den),
                    "{}: net {}/{}",
                    e.label,
                    net.num,
                    net.den
                );
                sum = reduced(sum.0 * pr.den + pr.num * sum.1, sum.1 * pr.den);
            }
            assert_eq!(sum, (1, 1), "{}: the law sums to one", e.label);
            assert_eq!(
                l.outcomes.len(),
                law.len(),
                "{}: every net in the law",
                e.label
            );
        }
    }
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_bets() {
    // SMALL, TOTAL 10, DOUBLE 3 and ANY TRIPLE at 1 MINE: C = 1/36 + 1/16 + 1/27 + 1/36.
    let book = [
        Bet {
            kind: sb::SMALL,
            amount: MINE,
        },
        Bet {
            kind: sb::total(10),
            amount: MINE,
        },
        Bet {
            kind: sb::double(3),
            amount: MINE,
        },
        Bet {
            kind: sb::ANY_TRIPLE,
            amount: MINE,
        },
    ];
    let q = round::quote(POUR, &book).unwrap();
    // Over 432: 12 + 27 + 16 + 12.
    assert_eq!(q.cost, MINE * 67 / 432);
    // The worst for the house: 3 3 3, where DOUBLE 3 wins 12 and ANY TRIPLE 34, SMALL and TOTAL 10
    // lose; or 3 3 4 (SMALL, TOTAL 10 and DOUBLE 3: 1 + 6.5 + 12, less ANY TRIPLE's 1).
    assert_eq!(q.max_profit, (12 + 34 - 2) * MINE);
    // SMALL and BIG never both win, and a triple loses both.
    let both = [
        Bet {
            kind: sb::SMALL,
            amount: MINE,
        },
        Bet {
            kind: sb::BIG,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(POUR, &both).unwrap().max_profit, 0);
    // A total of 3 or 18 is no bet of its own; an unknown id refuses the whole book.
    for k in [18, 19, 20, 27, 30, 37, 47] {
        assert!(
            round::quote(
                POUR,
                &[Bet {
                    kind: k,
                    amount: MINE
                }]
            )
            .is_err(),
            "{k}"
        );
    }
}

#[test]
fn pours_from_the_seed_have_the_sheets_chances() {
    let n = 216_000u64;
    let mut totals = [0u64; 19];
    for i in 0..n {
        let s = keccak256(&[b"draupnir/pour/par".as_slice(), &i.to_be_bytes()].concat());
        let d = games::game(POUR).unwrap().draw(&mut Draws::new(s, i, 0));
        let d = pour::dice_of(&d).unwrap();
        totals[d.iter().map(|&x| usize::from(x)).sum::<usize>()] += 1;
    }
    let ways = [
        0, 0, 0, 1, 3, 6, 10, 15, 21, 25, 27, 27, 25, 21, 15, 10, 6, 3, 1,
    ];
    let per = n as f64 / 216.0;
    let chi: f64 = (3..=18)
        .map(|t| {
            let e = per * f64::from(ways[t]);
            (totals[t] as f64 - e).powi(2) / e
        })
        .sum();
    // 15 degrees of freedom: far beyond 0.1% at 37.7.
    assert!(chi < 37.7, "chi-square {chi}");
}
