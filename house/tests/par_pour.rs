//! Pour's par sheet (`docs/build/par/pour.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 107, each is proved by enumerating all 216 ordered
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
    // 37 bets on this block of the sheet, and the 14 BRIGHT TOTAL bets on their own below.
    assert_eq!(cat.len(), 37 + 14);
    let covered: Vec<u64> = rows.iter().flat_map(|r| r.kinds.clone()).collect();
    assert_eq!(
        covered,
        cat.iter()
            .map(|e| e.kind)
            .filter(|&k| k < 100)
            .collect::<Vec<_>>(),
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

// Bright bands (MECHANICS 3.8): BRIGHT TOTAL 4 to 17, ids 104 to 117, on their own block of the
// sheet. Each round lights three distinct totals of 4 to 17, each with a multiple, from the
// round's draws after the levels.

struct BrightRow {
    kind: u64,
    wager: String,
    plain: (u128, u128),
    top: (u128, u128),
    wins: u128,
    ret: (u128, u128),
    c: (u128, u128),
    long: bool,
}

fn bright_sheet() -> Vec<BrightRow> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/pour.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/pour.md");
    let body = text
        .split("<!-- par:pour-bright:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:pour-bright:end -->")
        .next()
        .unwrap();
    let times = |s: &str| {
        let s = s.trim().trim_start_matches('×');
        let (w, f) = s.split_once('.').unwrap_or((s, ""));
        let den = 10u128.pow(f.len() as u32);
        reduced(
            w.parse::<u128>().unwrap() * den + f.parse::<u128>().unwrap_or(0),
            den,
        )
    };
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("pour."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            BrightRow {
                kind: c[2].parse().unwrap(),
                wager: c[3].to_string(),
                plain: times(c[4]),
                top: times(c[5]),
                wins: c[6].parse().unwrap(),
                ret: frac(c[7]),
                c: frac(c[8]),
                long: match c[10] {
                    "yes" => true,
                    "no" => false,
                    x => panic!("long: {x}"),
                },
            }
        })
        .collect()
}

/// Every set of three lit totals, each with its multiple, and its weight: the number of the
/// draw's `14 x 20 x 13 x 20 x 12 x 20` equally likely picks that light it, in any order
/// (`the_bands_are_drawn_exactly` proves it). The weights sum to that domain.
fn band_classes() -> Vec<([(u8, u8); 3], u128)> {
    let mut out = Vec::new();
    for a in 4..=17u8 {
        for b in a + 1..=17 {
            for c in b + 1..=17 {
                for &(ma, wa) in &pour::BANDS {
                    for &(mb, wb) in &pour::BANDS {
                        for &(mc, wc) in &pour::BANDS {
                            // The three orders a set can be drawn in, twice over: 6 ways.
                            out.push(([(a, ma), (b, mb), (c, mc)], 6 * u128::from(wa * wb * wc)));
                        }
                    }
                }
            }
        }
    }
    out
}

const DOMAIN: u128 = 14 * 20 * 13 * 20 * 12 * 20;

fn with_bands(d: [u8; 3], bands: &[(u8, u8); 3]) -> Vec<u8> {
    let mut o = d.to_vec();
    for &(t, m) in bands {
        o.extend([t, m]);
    }
    o
}

#[test]
fn the_bands_are_drawn_exactly() {
    // The whole domain of the draws that light the bands, through the rules module's own map.
    let mut law: BTreeMap<[(u8, u8); 3], u128> = BTreeMap::new();
    let mut seen = 0u128;
    for p0 in 0..14 {
        for p1 in 0..20 {
            for p2 in 0..13 {
                for p3 in 0..20 {
                    for p4 in 0..12 {
                        for p5 in 0..20 {
                            let mut b = pour::bands_from([p0, p1, p2, p3, p4, p5]).unwrap();
                            b.sort_unstable();
                            assert!(b[0].0 < b[1].0 && b[1].0 < b[2].0, "three distinct");
                            *law.entry(b).or_default() += 1;
                            seen += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(seen, DOMAIN);
    let classes = band_classes();
    assert_eq!(classes.len(), 364 * 64);
    assert_eq!(law.len(), classes.len());
    assert_eq!(classes.iter().map(|(_, w)| w).sum::<u128>(), DOMAIN);
    for (bands, w) in &classes {
        assert_eq!(law.get(bands), Some(w), "{bands:?}");
    }
    // So a given total is lit 3 rounds in 14, and a lit total carries x2, x3, x5, x10 with
    // chances 10, 6, 3, 1 in 20, whatever else is lit.
    for t in 4..=17u8 {
        for &(m, w) in &pour::BANDS {
            let lit: u128 = classes
                .iter()
                .filter(|(b, _)| b.contains(&(t, m)))
                .map(|(_, w)| w)
                .sum();
            assert_eq!(reduced(lit, DOMAIN), reduced(3 * u128::from(w), 14 * 20));
        }
    }
    // Out of range is no draw.
    assert!(pour::bands_from([14, 0, 0, 0, 0, 0]).is_none());
    assert!(pour::bands_from([0, 0, 13, 0, 0, 0]).is_none());
    assert!(pour::bands_from([0, 0, 0, 0, 0, 20]).is_none());
}

#[test]
fn the_bright_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = bright_sheet();
    assert_eq!(rows.len(), 14);
    let game = games::game(POUR).unwrap();
    let cat = game.catalogue();
    let bright: Vec<u64> = cat.iter().map(|e| e.kind).filter(|&k| k >= 100).collect();
    assert_eq!(bright, (104..=117).collect::<Vec<_>>());
    assert_eq!(
        rows.iter().map(|r| r.kind).collect::<Vec<_>>(),
        bright,
        "every bright bet has its row"
    );
    // A stake of 100 makes every return in hundredths whole.
    let stake = 100u128;
    let book: Vec<Bet> = bright
        .iter()
        .map(|&kind| Bet {
            kind,
            amount: stake,
        })
        .collect();
    let classes = band_classes();
    let whole = 216 * DOMAIN;
    // Every ordered pour, every set of lit bands and every multiple, through the rules module.
    let mut back = vec![0u128; book.len()];
    let mut wins = vec![0u128; book.len()];
    let mut law: Vec<BTreeMap<(i128, u128), u128>> = vec![BTreeMap::new(); book.len()];
    for d in pours() {
        let sum: u8 = d.iter().sum();
        for (bands, w) in &classes {
            let r = game.settle(&book, &with_bands(d, bands)).unwrap();
            for (i, &r) in r.iter().enumerate() {
                back[i] += w * r;
                let net = if r >= stake {
                    let (n, dd) = reduced(r - stake, stake);
                    (n as i128, dd)
                } else {
                    (-1, 1)
                };
                *law[i].entry(net).or_default() += w;
            }
        }
        for (i, b) in book.iter().enumerate() {
            wins[i] += u128::from(u64::from(sum) + 100 == b.kind);
        }
    }
    for (i, row) in rows.iter().enumerate() {
        let e = cat.iter().find(|e| e.kind == row.kind).unwrap();
        let t = (row.kind - 100) as u8;
        assert_eq!(e.wager, row.wager);
        assert_eq!(e.label, format!("Bright total {t}"));
        assert_eq!((e.edge.num, e.edge.den), row.c, "{}", e.label);
        // The plain figure, and the x10 top that the catalogue's pay and the limits read.
        assert_eq!(
            reduced(pour::bright_return(t), 100),
            row.plain,
            "{}",
            e.label
        );
        let (p, pq) = target(row.kind).unwrap().best();
        assert_eq!(reduced(p + pq, pq), row.top, "{}", e.label);
        assert_eq!(reduced(10 * row.plain.0, row.plain.1), row.top);
        assert_eq!(e.ratio, Some((p, pq)));
        assert_eq!(e.pays, p.div_ceil(pq));
        assert!(e.pays < mine_kernel::house::TOP_RETURN);
        assert_eq!(wins[i], row.wins, "{}", e.label);
        assert_eq!(reduced(back[i], stake * whole), row.ret, "{}", e.label);
        assert_eq!(
            reduced(stake * whole - back[i], stake * whole),
            row.c,
            "{}: C by enumeration",
            e.label
        );
        // The law the catalogue serves: plain, then lit at x2, x3, x5, x10, then a loss.
        let l = pour::law(e.wager).unwrap();
        assert_eq!(l.edge, e.edge);
        assert_eq!(l.max_profit, e.pays);
        assert_eq!(l.outcomes.len(), 6);
        assert_eq!(
            l.outcomes.len(),
            law[i].len(),
            "{}: every net in the law",
            e.label
        );
        let mults = [1u128, 2, 3, 5, 10];
        for (j, (pr, net)) in l.outcomes.iter().enumerate() {
            let ways = law[i].get(&(net.num, net.den)).copied().unwrap_or(0);
            assert_eq!(
                reduced(ways, whole),
                (pr.num, pr.den),
                "{}: net {net:?}",
                e.label
            );
            if let Some(&m) = mults.get(j) {
                let r = m * pour::bright_return(t);
                assert_eq!((net.num, net.den), {
                    let (n, d) = reduced(r - 100, 100);
                    (n as i128, d)
                });
            } else {
                assert_eq!((net.num, net.den), (-1, 1));
            }
        }
        // A long shot by its top: BRIGHT TOTAL 4 to 6 and 15 to 17.
        let q = round::quote(
            POUR,
            &[Bet {
                kind: row.kind,
                amount: MINE,
            }],
        )
        .unwrap();
        assert_eq!(q.long, row.long, "{}", e.label);
        assert_eq!(q.long, !(7..=14).contains(&t));
        assert_eq!(q.max_profit, MINE * p / pq, "{}", e.label);
    }
    // The plain bets settle on the bands' outcomes as on their three levels.
    let plain: Vec<Bet> = cat
        .iter()
        .filter(|e| e.kind < 100)
        .map(|e| Bet {
            kind: e.kind,
            amount: 2,
        })
        .collect();
    for d in pours() {
        let three = game.settle(&plain, &d).unwrap();
        for (bands, _) in classes.iter().step_by(97) {
            assert_eq!(game.settle(&plain, &with_bands(d, bands)).unwrap(), three);
        }
        // And a bright bet does not settle on three levels alone.
        assert!(game.settle(&book, &d).is_none());
    }
}

/// The most a book wins over every pour, set of bands and multiple, by brute force.
fn brute_worst(book: &[Bet]) -> u128 {
    let game = games::game(POUR).unwrap();
    let stake: u128 = book.iter().map(|b| b.amount).sum();
    let classes = band_classes();
    let mut most = 0u128;
    for d in pours() {
        for (bands, _) in &classes {
            let r: u128 = game
                .settle(book, &with_bands(d, bands))
                .unwrap()
                .iter()
                .sum();
            most = most.max(r.saturating_sub(stake));
        }
    }
    most
}

#[test]
fn a_bright_book_reserves_its_worst_case_and_earns_its_c() {
    let at = |kind: u64, amount: u128| Bet { kind, amount };
    // Every BRIGHT TOTAL at 1 MINE: the worst is 4 or 17 lit at x10, 465.5 back, less the 13
    // others lost and its own stake.
    let all: Vec<Bet> = (104..=117).map(|k| at(k, MINE)).collect();
    let q = round::quote(POUR, &all).unwrap();
    assert_eq!(q.max_profit, MINE * 4655 / 10 - 14 * MINE);
    assert_eq!(q.max_profit, brute_worst(&all));
    assert!(q.long);
    // C: each row's, summed exactly.
    let cat = games::catalogue(POUR);
    let (mut n, mut d) = (0u128, 1u128);
    for b in &all {
        let e = cat.iter().find(|e| e.kind == b.kind).unwrap();
        (n, d) = reduced(n * e.edge.den + e.edge.num * d, d * e.edge.den);
    }
    assert_eq!(q.cost, MINE * n / d);
    // A middle book that hedges: BRIGHT TOTAL 10 and 11, TOTAL 10, SMALL and BIG.
    let middle = [
        at(sb::SMALL, MINE),
        at(sb::BIG, MINE),
        at(sb::total(10), MINE),
        at(sb::bright(10), MINE),
        at(sb::bright(11), MINE / 10 * 3),
    ];
    let q = round::quote(POUR, &middle).unwrap();
    // 10 lit at x10: SMALL 2, TOTAL 10 7.5, BRIGHT 10 51.3 back on a stake of 4.3.
    assert_eq!(q.max_profit, MINE * (20 + 75 + 513) / 10 - MINE * 43 / 10);
    assert_eq!(q.max_profit, brute_worst(&middle));
    assert!(!q.long);
    // Returns are exact at the least stake and at a stake of odd hundredths: no flooring.
    for amount in [MINE / 10, MINE / 100 * 11, MINE / 100 * 37] {
        let book: Vec<Bet> = (104..=117).map(|k| at(k, amount)).collect();
        for d in [[1, 1, 2], [2, 3, 5], [4, 6, 6], [6, 6, 5]] {
            let sum: u8 = d.iter().sum();
            for &(m, _) in &pour::BANDS {
                let others: Vec<u8> = (4..=17).filter(|&t| t != sum).take(2).collect();
                let o = with_bands(d, &[(others[0], 3), (sum, m), (others[1], 2)]);
                let r = games::game(POUR).unwrap().settle(&book, &o).unwrap();
                for (b, r) in book.iter().zip(&r) {
                    if b.kind == u64::from(sum) + 100 {
                        let exact = b.amount * u128::from(m) * pour::bright_return(sum);
                        assert_eq!(exact % 100, 0);
                        assert_eq!(*r, exact / 100);
                    } else {
                        assert_eq!(*r, 0);
                    }
                }
            }
        }
    }
    // Ids around the bright bets are no bets.
    for k in [100, 101, 102, 103, 118, 119, 120] {
        assert!(round::quote(POUR, &[at(k, MINE)]).is_err(), "{k}");
    }
}

#[test]
fn the_seeds_bands_have_the_sheets_chances_and_are_apart_from_the_book() {
    let n = 140_000u64;
    let mut lit = [0u64; 18];
    let mut mults = BTreeMap::<u8, u64>::new();
    let plain = [Bet {
        kind: sb::SMALL,
        amount: MINE,
    }];
    let bright = [
        Bet {
            kind: sb::SMALL,
            amount: MINE,
        },
        Bet {
            kind: sb::bright(10),
            amount: MINE,
        },
    ];
    for i in 0..n {
        let s = keccak256(&[b"draupnir/pour/bands".as_slice(), &i.to_be_bytes()].concat());
        let bands = pour::bands_from_seed(&s, i);
        for (t, m) in bands {
            lit[usize::from(t)] += 1;
            *mults.entry(m).or_default() += 1;
        }
        if i < 2_000 {
            // A book's round draws the same levels whatever it holds, and a bright book keeps the
            // seed's bands after them.
            let a = round::play(POUR, i, &plain, &s).unwrap();
            let b = round::play(POUR, i, &bright, &s).unwrap();
            assert_eq!(a.outcome.len(), 3);
            assert_eq!(b.outcome.len(), 9);
            assert_eq!(a.outcome[..], b.outcome[..3]);
            assert_eq!(pour::read(&b.outcome).unwrap().1, Some(bands));
            assert_eq!(a.returns[0], b.returns[0]);
        }
    }
    // Each total lit 3 times in 14: 13 degrees of freedom, beyond 0.1% at 34.5.
    let per = (3 * n) as f64 / 14.0;
    let chi: f64 = (4..=17).map(|t| (lit[t] as f64 - per).powi(2) / per).sum();
    assert!(chi < 34.5, "chi-square {chi}");
    // Multiples 10, 6, 3, 1 in 20: 3 degrees of freedom, beyond 0.1% at 16.3.
    let bands = (3 * n) as f64;
    let chi: f64 = pour::BANDS
        .iter()
        .map(|&(m, w)| {
            let e = bands * w as f64 / 20.0;
            (mults[&m] as f64 - e).powi(2) / e
        })
        .sum();
    assert!(chi < 16.3, "chi-square {chi}");
}
