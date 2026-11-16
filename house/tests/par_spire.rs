//! Spire's par sheet (`docs/build/par/spire.md`) against the chain: every row's count, payout and
//! exact expected cost equal the catalogue of game 100, and each is proved by enumeration over the
//! 38 pockets through the rules module itself; and the KINDLED windows (MECHANICS 3.1), proved by
//! enumeration over every pocket, every ordered triple of kindled windows and every multiple.

use mine_house::games::roulette::KINDLED_WAGER;
use mine_house::games::{self, Bet, ROULETTE};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug)]
struct Row {
    wager: String,
    count: usize,
    pockets: u128,
    pays: u128,
    ret: (u128, u128),
    c: (u128, u128),
}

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

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/spire.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/spire.md");
    let body = text
        .split("<!-- par:spire:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:spire:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("american-roulette."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                wager: c[2].to_string(),
                count: c[3].parse().unwrap(),
                pockets: c[4].parse().unwrap(),
                pays: c[5].trim_end_matches(":1").parse().unwrap(),
                ret: frac(c[7]),
                c: frac(c[8]),
            }
        })
        .collect()
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 10, "ten rows");
    assert_eq!(rows.iter().map(|r| r.count).sum::<usize>(), 159);
    let game = games::game(ROULETTE).expect("Roulette is in the registry");
    // The classic bets: the engine's 159 targets, ids 0 to 158 in roster order, first in the
    // catalogue. The KINDLED bets after them have their own block of the sheet (below).
    let cat: Vec<_> = game
        .catalogue()
        .into_iter()
        .filter(|e| e.wager != KINDLED_WAGER)
        .collect();
    assert_eq!(cat.len(), 159);
    assert!(cat.iter().enumerate().all(|(i, e)| e.kind == i as u64));
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for e in &cat {
        let row = rows
            .iter()
            .find(|r| r.wager == e.wager)
            .unwrap_or_else(|| panic!("{} has no row", e.wager));
        *seen.entry(e.wager.to_string()).or_default() += 1;
        // The catalogue's figures are the row's.
        assert_eq!(e.pays, row.pays, "{}", e.label);
        assert_eq!(
            (e.edge.num, e.edge.den),
            reduced(row.c.0, row.c.1),
            "{}",
            e.label
        );
        // Enumeration: settle one unit on each of the 38 pockets through the rules module.
        let unit = 1_000_000u128;
        let mut wins = 0u128;
        let mut back = 0u128;
        for p in 0u8..38 {
            let r = game
                .settle(
                    &[Bet {
                        kind: e.kind,
                        amount: unit,
                    }],
                    &[p],
                )
                .expect("settles")[0];
            if r > 0 {
                wins += 1;
                assert_eq!(r, unit * (row.pays + 1), "{} on pocket {p}", e.label);
            }
            back += r;
        }
        assert_eq!(wins, row.pockets, "{}: pockets", e.label);
        // Return per unit k(b+1)/38, and C = 1 - that, exactly.
        assert_eq!(
            reduced(back / unit, 38),
            reduced(row.ret.0, row.ret.1),
            "{}: return",
            e.label
        );
        assert_eq!(
            reduced(38 - back / unit, 38),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
        // And the closed form.
        assert_eq!(
            38 - row.pockets * (row.pays + 1),
            row.c.0 * 38 / row.c.1,
            "{}: C by the closed form",
            e.label
        );
    }
    for r in &rows {
        assert_eq!(
            seen.get(&r.wager).copied().unwrap_or(0),
            r.count,
            "{}: count",
            r.wager
        );
    }
    // Every bet on the American wheel is above 5% of its stake, as the sheet says: 1/19 on all but
    // the five-number bet, 3/38 on it.
    assert!(cat.iter().all(|e| e.edge.num * 20 > e.edge.den));
    let five: Vec<_> = cat
        .iter()
        .filter(|e| (e.edge.num, e.edge.den) == (3, 38))
        .map(|e| e.label.clone())
        .collect();
    assert_eq!(five, vec!["Five 0/00/1/2/3".to_string()]);
    assert!(cat
        .iter()
        .filter(|e| e.label != five[0])
        .all(|e| (e.edge.num, e.edge.den) == (1, 19)));
}

// ---------------------------------------------------------------------------------------------
// Kindled windows (MECHANICS 3.1; the sheet's "Kindled windows").

mod kindled {
    use super::{frac, reduced};
    use mine_house::draw::{self, Draws};
    use mine_house::games::roulette::{
        self, kindle, kindled, multiple, outcome_of, windows, Roulette, KINDLED, KINDLED_EDGE,
        KINDLED_LAW, KINDLED_OUTCOME, KINDLED_WAGER, MULTIPLES, MULTIPLE_WEIGHT, PLAIN,
    };
    use mine_house::games::{self, Bet, ROULETTE};
    use mine_house::round;
    use mine_house::rules::{Game, Step};
    use mine_kernel::MINE;
    use num_bigint::BigInt;
    use num_rational::BigRational;
    use num_traits::{One, Zero};
    use std::path::PathBuf;

    struct Row {
        count: usize,
        kinds: (u64, u64),
        top: u128,
        wins: u128,
        ret: (u128, u128),
        c: (u128, u128),
    }

    fn sheet() -> Vec<Row> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/spire.md");
        let text = std::fs::read_to_string(&path).expect("docs/build/par/spire.md");
        let body = text
            .split("<!-- par:spire-kindled:start -->")
            .nth(1)
            .unwrap()
            .split("<!-- par:spire-kindled:end -->")
            .next()
            .unwrap();
        body.lines()
            .filter(|l| l.starts_with('|') && l.contains(KINDLED_WAGER))
            .map(|l| {
                let c: Vec<&str> = l.split('|').map(str::trim).collect();
                assert_eq!(c[2], KINDLED_WAGER);
                let (a, b) = c[4].split_once('–').expect("a range of kinds");
                Row {
                    count: c[3].parse().unwrap(),
                    kinds: (a.parse().unwrap(), b.parse().unwrap()),
                    top: c[5].split(':').next().unwrap().parse().unwrap(),
                    wins: c[6].parse().unwrap(),
                    ret: frac(c[7]),
                    c: frac(c[8]),
                }
            })
            .collect()
    }

    fn q(n: u128, d: u128) -> BigRational {
        BigRational::new(BigInt::from(n), BigInt::from(d))
    }

    fn book() -> Vec<Bet> {
        (0..38)
            .map(|n| Bet {
                kind: KINDLED + n,
                amount: 2,
            })
            .collect()
    }

    #[test]
    fn the_kindled_rows_are_the_chains_catalogue() {
        let rows = sheet();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        let cat = Roulette.catalogue();
        // The classic 159 first, in their places, then the 38 KINDLED.
        assert_eq!(cat.len(), 159 + 38);
        let k: Vec<_> = cat.iter().filter(|e| e.wager == KINDLED_WAGER).collect();
        assert_eq!(k.len(), r.count);
        assert_eq!(
            (k[0].kind, k[k.len() - 1].kind),
            r.kinds,
            "the sheet's kinds"
        );
        for (n, e) in k.iter().enumerate() {
            assert_eq!(e.kind, KINDLED + n as u64);
            assert_eq!(e.pays, r.top);
            assert_eq!(e.ratio, None);
            assert!(!e.removable && !e.half_on_tie);
            assert_eq!((e.edge.num, e.edge.den), reduced(r.c.0, r.c.1));
            let p = mine_edge_rules::american_roulette::Pocket::from_index(n as u8);
            assert_eq!(e.label, format!("Kindled {}", p.label()));
            assert_eq!(e.mnemonic, format!("k{}", p.label()));
        }
        // Kinds 159 to 199 and from 238 are no bet.
        for kind in (159..200).chain(238..260) {
            assert!(cat.iter().all(|e| e.kind != kind));
            assert_eq!(
                round::check(&Roulette, &[Bet { kind, amount: MINE }]),
                Err("house/no-such-bet")
            );
        }
        // The sheet's figures by the closed form: 1 - (35 x 61/2 + 3 x 100)/38^2.
        let mean: u128 = MULTIPLES
            .iter()
            .map(|(m, w)| u128::from(*m) * u128::from(*w))
            .sum::<u128>()
            / u128::from(MULTIPLE_WEIGHT);
        assert_eq!(mean, 100);
        assert_eq!(MULTIPLES.iter().map(|m| m.1).sum::<u32>(), MULTIPLE_WEIGHT);
        // Return per unit times 2 x 38^2: 35 x 61 + 2 x 3 x 100.
        let back2 = 35 * PLAIN.0 * 2 / PLAIN.1 + 2 * 3 * mean;
        assert_eq!(reduced(back2, 2 * 38 * 38), reduced(r.ret.0, r.ret.1));
        assert_eq!(
            reduced(2 * 38 * 38 - back2, 2 * 38 * 38),
            reduced(r.c.0, r.c.1)
        );
        assert_eq!((KINDLED_EDGE.num, KINDLED_EDGE.den), (153, 2888));
        assert_eq!(r.wins, 1);
        // Above 5% of its stake, as the sheet lists it.
        const { assert!(KINDLED_EDGE.num * 20 > KINDLED_EDGE.den) };
        // The top return is under the cap, and a long shot.
        assert!(r.top < mine_kernel::house::TOP_RETURN);
        assert!(r.top + 1 > mine_kernel::house::LONG_RETURN);
    }

    #[test]
    fn the_catalogues_law_is_the_rule_and_its_c() {
        assert_eq!(roulette::law(KINDLED_WAGER), Some(&KINDLED_LAW));
        assert_eq!(roulette::law("american-roulette.straight"), None);
        let mut p = BigRational::zero();
        let mut net = BigRational::zero();
        for (pr, n) in KINDLED_LAW.outcomes {
            let pr = q(pr.num, pr.den);
            let n = BigRational::new(BigInt::from(n.num), BigInt::from(n.den));
            p += &pr;
            net += pr * n;
        }
        assert_eq!(p, BigRational::one());
        assert_eq!(-net, q(153, 2888));
        assert_eq!(KINDLED_LAW.max_profit, 499);
        // The catalogue row carries it for the page.
        let cat = mine_house::view::catalogue(ROULETTE);
        let bets = match &cat {
            mine_core::json::Json::Obj(m) => m.get("bets").cloned().unwrap(),
            _ => panic!(),
        };
        let s = format!("{bets:?}");
        assert!(s.contains("spire.kindled"));
        assert!(s.contains("153/2888"));
        assert!(s.contains("3/28880"));
    }

    #[test]
    fn the_draw_kindles_every_ordered_triple_once_and_each_multiple_by_its_weight() {
        let mut seen = vec![0u32; 38 * 38 * 38];
        let mut sets = std::collections::BTreeMap::<[u8; 3], u32>::new();
        for a in 0..38 {
            for b in 0..37 {
                for c in 0..36 {
                    let w = windows(a, b, c).expect("in range");
                    assert!(w[0] != w[1] && w[1] != w[2] && w[0] != w[2]);
                    assert!(w.iter().all(|x| *x < 38));
                    seen[usize::from(w[0]) * 1444 + usize::from(w[1]) * 38 + usize::from(w[2])] +=
                        1;
                    let mut s = w;
                    s.sort();
                    *sets.entry(s).or_default() += 1;
                }
            }
        }
        // Each ordered triple of distinct windows exactly once: a bijection.
        let mut triples = 0;
        for x in 0..38usize {
            for y in 0..38usize {
                for z in 0..38usize {
                    let n = seen[x * 1444 + y * 38 + z];
                    if x != y && y != z && x != z {
                        assert_eq!(n, 1);
                        triples += 1;
                    } else {
                        assert_eq!(n, 0);
                    }
                }
            }
        }
        assert_eq!(triples, 38 * 37 * 36);
        // So each set of three windows from six orders: chance 1/8436, and a window 3 in 38.
        assert_eq!(sets.len(), 8436);
        assert!(sets.values().all(|n| *n == 6));
        for n in 0u8..38 {
            let with = sets.keys().filter(|s| s.contains(&n)).count();
            assert_eq!(reduced(with as u128, 8436), (3, 38));
        }
        assert_eq!(windows(38, 0, 0), None);
        assert_eq!(windows(0, 37, 0), None);
        assert_eq!(windows(0, 0, 36), None);
        // The multiple: 12, 5, 2 and 1 of the 20 draws.
        let mut by = std::collections::BTreeMap::<u16, u32>::new();
        for d in 0..u128::from(MULTIPLE_WEIGHT) {
            *by.entry(multiple(d).unwrap()).or_default() += 1;
        }
        assert_eq!(
            by.into_iter().collect::<Vec<_>>(),
            MULTIPLES.iter().map(|(m, w)| (*m, *w)).collect::<Vec<_>>()
        );
        assert_eq!(multiple(u128::from(MULTIPLE_WEIGHT)), None);
    }

    #[test]
    fn open_draws_the_pocket_first_and_the_kindling_after_and_only_for_a_kindled_book() {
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
        let mixed = [
            Bet {
                kind: 17,
                amount: MINE,
            },
            Bet {
                kind: KINDLED + 17,
                amount: MINE,
            },
        ];
        for r in 0..400u64 {
            let seed = mine_core::hash::keccak256(&r.to_be_bytes());
            let pocket = draw::int(&seed, r, 0, 0, 38) as u8;
            // A classic book: one byte, the pocket, as it always was.
            let Some(Step::Done { outcome, returns }) =
                Roulette.open(&classic, &mut Draws::new(seed, r, 0))
            else {
                panic!()
            };
            assert_eq!(outcome, vec![pocket]);
            assert_eq!(returns, Roulette.settle(&classic, &[pocket]).unwrap());
            // A kindled book: the same pocket, then draws 1 to 6.
            let Some(Step::Done { outcome, returns }) =
                Roulette.open(&mixed, &mut Draws::new(seed, r, 0))
            else {
                panic!()
            };
            assert_eq!(outcome.len(), KINDLED_OUTCOME);
            assert_eq!(outcome[0], pocket);
            let w = windows(
                draw::int(&seed, r, 0, 1, 38),
                draw::int(&seed, r, 0, 2, 37),
                draw::int(&seed, r, 0, 3, 36),
            )
            .unwrap();
            let mut k = [(0u8, 0u16); 3];
            for i in 0..3 {
                k[i] = (
                    w[i],
                    multiple(draw::int(&seed, r, 0, 4 + i as u32, 20)).unwrap(),
                );
            }
            assert_eq!(outcome, outcome_of(pocket, &k));
            assert_eq!(
                kindle(&mut {
                    let mut d = Draws::new(seed, r, 0);
                    d.int(38);
                    d
                }),
                k
            );
            assert_eq!(kindled(&outcome), Some((pocket, Some(k))));
            // The classic bet is paid on the pocket alone.
            assert_eq!(
                returns[0],
                Roulette.settle(&classic[..1], &[pocket]).unwrap()[0]
            );
        }
    }

    #[test]
    fn a_record_that_is_not_a_spire_round_is_refused() {
        let b = [Bet {
            kind: KINDLED,
            amount: MINE,
        }];
        let good = outcome_of(0, &[(0, 500), (1, 50), (37, 100)]);
        assert_eq!(Roulette.settle(&b, &good), Some(vec![500 * MINE]));
        let bad: Vec<Vec<u8>> = vec![
            vec![],
            vec![38],
            good[..9].to_vec(),
            [good.clone(), vec![0]].concat(),
            outcome_of(38, &[(0, 500), (1, 50), (37, 100)]),
            outcome_of(0, &[(0, 500), (0, 50), (37, 100)]),
            outcome_of(0, &[(0, 500), (38, 50), (37, 100)]),
            outcome_of(0, &[(0, 499), (1, 50), (37, 100)]),
            outcome_of(0, &[(0, 1), (1, 50), (37, 100)]),
        ];
        for o in bad {
            assert_eq!(Roulette.settle(&b, &o), None, "{o:?}");
            assert_eq!(kindled(&o), None, "{o:?}");
        }
        // The worked example of the sheet: pocket 17; 17 at x500, 3 at x50, 00 at x100.
        let ex = [0x11, 0x11, 0x01, 0xf4, 0x03, 0x00, 0x32, 0x25, 0x00, 0x64];
        assert_eq!(
            kindled(&ex),
            Some((17, Some([(17, 500), (3, 50), (37, 100)])))
        );
        let k17 = [Bet {
            kind: KINDLED + 17,
            amount: MINE,
        }];
        assert_eq!(Roulette.settle(&k17, &ex), Some(vec![500 * MINE]));
        // Plain: 17 not kindled returns x30.5; a one-byte outcome is the same.
        let plain = outcome_of(17, &[(3, 500), (4, 50), (5, 100)]);
        assert_eq!(Roulette.settle(&k17, &plain), Some(vec![61 * MINE / 2]));
        assert_eq!(Roulette.settle(&k17, &[17]), Some(vec![61 * MINE / 2]));
        // Kindled but not the pocket: nothing.
        let miss = outcome_of(3, &[(17, 500), (4, 50), (5, 100)]);
        assert_eq!(Roulette.settle(&k17, &miss), Some(vec![0]));
    }

    /// Every outcome of the law: each pocket, each ordered triple of kindled windows (the draw's
    /// bijection, 50,616 of them, each 1 in 50,616), and each window's multiple class with its
    /// weight (4^3 = 64 combinations, weights out of 20^3), a book of all 38 KINDLED bets settled
    /// through the rules module on every one. Each bet's mean return and mean square are then
    /// exact.
    #[test]
    fn every_kindled_bets_c_by_enumeration_of_pocket_kindling_and_multiples() {
        let bets = book();
        let unit = 2u128;
        let n = bets.len();
        let triples: Vec<[u8; 3]> = (0..38)
            .flat_map(|a| (0..37).flat_map(move |b| (0..36).map(move |c| (a, b, c))))
            .map(|(a, b, c)| windows(a, b, c).unwrap())
            .collect();
        assert_eq!(triples.len(), 50_616);
        let classes: Vec<([u16; 3], u128)> = {
            let mut v = vec![];
            for x in MULTIPLES {
                for y in MULTIPLES {
                    for z in MULTIPLES {
                        v.push((
                            [x.0, y.0, z.0],
                            u128::from(x.1) * u128::from(y.1) * u128::from(z.1),
                        ));
                    }
                }
            }
            v
        };
        assert_eq!(classes.iter().map(|c| c.1).sum::<u128>(), 8000);
        // Sum over pockets in parallel: weight x return and weight x return^2 per bet.
        let per: Vec<(Vec<u128>, Vec<u128>)> = std::thread::scope(|s| {
            let hs: Vec<_> = (0u8..38)
                .map(|p| {
                    let (bets, triples, classes) = (&bets, &triples, &classes);
                    s.spawn(move || {
                        let mut sum = vec![0u128; n];
                        let mut sq = vec![0u128; n];
                        for t in triples {
                            for (m, w) in classes {
                                let k = [(t[0], m[0]), (t[1], m[1]), (t[2], m[2])];
                                let o = outcome_of(p, &k);
                                let r = Roulette.settle(bets, &o).expect("settles");
                                for i in 0..n {
                                    sum[i] += w * r[i];
                                    sq[i] += w * r[i] * r[i];
                                }
                            }
                        }
                        (sum, sq)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        // The whole space: 38 pockets x 50,616 triples x 8,000 weight.
        let space = 38u128 * 50_616 * 8000;
        #[allow(clippy::needless_range_loop)]
        for i in 0..n {
            let sum: u128 = per.iter().map(|x| x.0[i]).sum();
            let sq: u128 = per.iter().map(|x| x.1[i]).sum();
            let mean = q(sum, space * unit);
            let c = BigRational::one() - &mean;
            let e = Roulette
                .catalogue()
                .into_iter()
                .find(|e| e.kind == bets[i].kind)
                .unwrap();
            assert_eq!(c, q(e.edge.num, e.edge.den), "kind {}", bets[i].kind);
            if i < 38 {
                assert_eq!(c, q(153, 2888));
                let var = q(sq, space * unit * unit) - &mean * &mean;
                assert_eq!(var, q(535_803_115, 8_340_544), "the sheet's variance");
            }
        }
    }

    #[test]
    fn the_worst_case_is_the_window_at_its_largest_multiple_and_a_kindled_book_is_long() {
        // A classic book's quote is what it was: the most over the 38 pockets, not long.
        for book in [
            vec![
                Bet {
                    kind: 17,
                    amount: MINE,
                },
                Bet {
                    kind: 153,
                    amount: MINE,
                },
            ],
            vec![
                Bet {
                    kind: 153,
                    amount: MINE,
                },
                Bet {
                    kind: 154,
                    amount: MINE,
                },
            ],
            (0..38)
                .map(|k| Bet {
                    kind: k,
                    amount: MINE,
                })
                .collect(),
        ] {
            let stake: u128 = book.iter().map(|b| b.amount).sum();
            let best = (0u8..38)
                .map(|p| Roulette.settle(&book, &[p]).unwrap().iter().sum::<u128>())
                .max()
                .unwrap();
            let qt = round::quote(ROULETTE, &book).unwrap();
            assert_eq!(qt.max_profit, best.saturating_sub(stake));
            assert!(!qt.long);
        }
        // One KINDLED bet: 499 times its stake, long, C at 153/2888.
        let one = [Bet {
            kind: KINDLED + 17,
            amount: MINE,
        }];
        let qt = round::quote(ROULETTE, &one).unwrap();
        assert_eq!(qt.max_profit, 499 * MINE);
        assert!(qt.long);
        assert_eq!(qt.cost, MINE * 153 / 2888);
        assert_eq!(qt.cost_frac, (MINE * 153 % 2888) * round::SCALE / 2888);
        // With a straight on the same window: 500 + 36 less the stake of two.
        let two = [
            Bet {
                kind: 17,
                amount: MINE,
            },
            Bet {
                kind: KINDLED + 17,
                amount: MINE,
            },
        ];
        assert_eq!(round::quote(ROULETTE, &two).unwrap().max_profit, 534 * MINE);
        // All 38 KINDLED windows: only one window can be the pocket.
        let all: Vec<_> = (0..38)
            .map(|n| Bet {
                kind: KINDLED + n,
                amount: MINE,
            })
            .collect();
        assert_eq!(round::quote(ROULETTE, &all).unwrap().max_profit, 462 * MINE);
        // The worst case covers every drawn outcome: no outcome of any seed returns more.
        let gross_max = 500 * MINE;
        for r in 0..2000u64 {
            let seed = mine_core::hash::keccak256(&r.to_le_bytes());
            let Some(Step::Done { returns, .. }) = Roulette.open(&all, &mut Draws::new(seed, r, 0))
            else {
                panic!()
            };
            assert!(returns.iter().sum::<u128>() <= gross_max);
        }
        // The largest stake a read gives is from 499 a unit, held as a long shot.
        let e = games::catalogue(ROULETTE)
            .into_iter()
            .find(|e| e.kind == KINDLED)
            .unwrap();
        assert_eq!(mine_house::view::profit_per_unit(ROULETTE, &e), (499, true));
    }

    /// The classic bets are paid on the pocket alone, whatever is kindled: every classic bet, on
    /// every pocket, with the pocket kindled at each multiple and not kindled, returns what it
    /// returns on the one-byte outcome it always had.
    #[test]
    fn the_kindling_never_moves_a_classic_bets_return() {
        let classic: Vec<Bet> = (0..159).map(|kind| Bet { kind, amount: MINE }).collect();
        for p in 0u8..38 {
            let before: Vec<u128> = classic
                .chunks(48)
                .flat_map(|c| Roulette.settle(c, &[p]).unwrap())
                .collect();
            let mut kinds = vec![[((p + 1) % 38, 50), ((p + 2) % 38, 100), ((p + 3) % 38, 500)]];
            for (m, _) in MULTIPLES {
                kinds.push([(p, m), ((p + 5) % 38, 200), ((p + 9) % 38, 50)]);
            }
            for k in kinds {
                let o = outcome_of(p, &k);
                let after: Vec<u128> = classic
                    .chunks(48)
                    .flat_map(|c| Roulette.settle(c, &o).unwrap())
                    .collect();
                assert_eq!(after, before, "pocket {p}");
            }
        }
    }
}
