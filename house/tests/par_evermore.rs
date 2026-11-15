//! Evermore's par sheet (`docs/build/par/evermore.md`) against the chain: every tread's multiple
//! is 1.03^n to the hundredth, worked out again from 103^n in exact decimal; the chance the stair
//! reaches it telescopes to 0.97 / m_n exactly; every way of stepping off returns 0.97 of the
//! stake in expectation, so its EDGE (3%, credited at acceptance) is its exact expected cost; the
//! chain's draw gives each tread its exact chance; and the exposure the kernel works out is every
//! book's best together.

use mine_house::draw::Draws;
use mine_house::games::evermore::{self, Evermore, ENTRY, HUNDREDTHS, TOP};
use mine_house::games::{self, Bet, EVERMORE};
use mine_house::round;
use mine_house::rules::{ladder_outcome, ladder_read};
use mine_house::{Game, Sharing};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::Zero;
use std::path::PathBuf;

// ---- exact rationals ------------------------------------------------------------------------------

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Q(u128, u128);
impl Q {
    fn new(n: u128, d: u128) -> Q {
        let g = gcd(n, d);
        Q(n / g, d / g)
    }
    fn mul(self, o: Q) -> Q {
        let (g1, g2) = (gcd(self.0, o.1), gcd(o.0, self.1));
        Q::new((self.0 / g1) * (o.0 / g2), (self.1 / g2) * (o.1 / g1))
    }
}

fn frac(s: &str) -> Q {
    let (n, d) = s.trim().split_once('/').unwrap_or((s.trim(), "1"));
    Q::new(n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

/// 103^n in decimal digits, least significant first.
fn pow103(n: u32) -> Vec<u8> {
    let mut d = vec![1u8];
    for _ in 0..n {
        let mut carry = 0u32;
        for x in d.iter_mut() {
            let v = u32::from(*x) * 103 + carry;
            *x = (v % 10) as u8;
            carry = v / 10;
        }
        while carry > 0 {
            d.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    d
}

/// `103^n / 100^(n-1)` rounded half up: the digits of 103^n with the last 2n − 2 dropped, plus
/// one if the first dropped digit is 5 or more.
fn hundredths(n: u32) -> u32 {
    let d = pow103(n);
    let cut = (2 * n - 2) as usize;
    let mut v: u64 = 0;
    for &x in d[cut..].iter().rev() {
        v = v * 10 + u64::from(x);
    }
    if cut > 0 && d[cut - 1] >= 5 {
        v += 1;
    }
    v as u32
}

fn sheet(start: &str, end: &str) -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/evermore.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/evermore.md");
    let a = text.find(start).expect("table start");
    let b = text.find(end).expect("table end");
    text[a..b]
        .lines()
        .filter(|l| {
            l.starts_with("| ")
                && !l.starts_with("| ---")
                && !l.contains("Tread (bet")
                && !l.contains("| Mark")
        })
        .map(|l| {
            l.trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect()
        })
        .collect()
}

fn multiple(s: &str) -> u32 {
    let s = s.trim_start_matches('×');
    let (w, f) = s.split_once('.').unwrap();
    w.parse::<u32>().unwrap() * 100 + f.parse::<u32>().unwrap()
}

#[test]
fn every_tread_is_103_to_the_n_to_the_hundredth_and_within_the_top_return() {
    for n in 1..=TOP {
        assert_eq!(HUNDREDTHS[n as usize - 1], hundredths(n), "tread {n}");
    }
    assert!(
        hundredths(TOP + 1) > 100_000,
        "the next tread would pass 1,000 times"
    );
    assert!(HUNDREDTHS.windows(2).all(|w| w[1] > w[0]));
    let cat = Evermore.catalogue();
    assert_eq!(cat.len(), TOP as usize);
    for e in &cat {
        let h = u128::from(HUNDREDTHS[e.kind as usize - 1]);
        assert_eq!(e.edge.num * 100, 3 * e.edge.den, "C is 3% on every tread");
        let (p, q) = e.ratio.unwrap();
        assert_eq!(p * 100, (h - 100) * q, "tread {}'s profit", e.kind);
        assert!(e.pays < mine_kernel::house::TOP_RETURN);
    }
    assert!(matches!(Evermore.sharing(), Sharing::Ladder { .. }));
    assert_eq!(games::game(EVERMORE).unwrap().name(), "crash");
}

#[test]
fn the_par_sheet_is_the_chains_law() {
    let rows = sheet("<!-- par:evermore:start -->", "<!-- par:evermore:end -->");
    assert_eq!(rows.len(), TOP as usize);
    let mut reach = Q::new(1, 1);
    for (i, r) in rows.iter().enumerate() {
        let n = i as u32 + 1;
        assert_eq!(r[0].parse::<u32>().unwrap(), n);
        let h = HUNDREDTHS[i];
        assert_eq!(multiple(&r[1]), h, "tread {n}'s multiple");
        // The chance it holds, once the tread below has, from the rules module's own figures.
        let below = evermore::worth(n - 1).unwrap();
        reach = reach.mul(Q::new(u128::from(below), u128::from(h)));
        // It telescopes: 0.97 / m_n.
        assert_eq!(reach, Q::new(97, u128::from(h)), "tread {n}");
        assert_eq!(frac(&r[2]), reach, "the sheet's chance at tread {n}");
        assert_eq!(frac(&r[4]), Q::new(u128::from(h) - 100, 100));
        // Leaving here returns m_n with that chance: 0.97 of the stake, and C the rest.
        let expected = reach.mul(Q::new(u128::from(h), 100));
        assert_eq!(expected, Q::new(97, 100), "tread {n}'s expected return");
        assert_eq!(frac(&r[5]), expected);
        assert_eq!(frac(&r[6]), Q::new(3, 100));
    }
    assert_eq!(ENTRY, 97);
    // The bars: the first tread at or above each mark, and its exact chance.
    let marks = sheet(
        "<!-- par:evermore:marks:start -->",
        "<!-- par:evermore:marks:end -->",
    );
    assert_eq!(marks.len(), 5);
    for (m, row) in [150u32, 200, 500, 1_000, 10_000].iter().zip(&marks) {
        let n = HUNDREDTHS.iter().position(|h| h >= m).unwrap() as u32 + 1;
        assert_eq!(row[1].parse::<u32>().unwrap(), n);
        assert_eq!(multiple(&row[2]), HUNDREDTHS[n as usize - 1]);
        assert_eq!(
            frac(&row[3]),
            Q::new(97, u128::from(HUNDREDTHS[n as usize - 1]))
        );
    }
}

/// The chance the stair reaches tread `n`, exactly: 1 at the foot, 97 / (100 m_n) after.
fn reach(n: u32) -> Q {
    if n == 0 {
        Q::new(1, 1)
    } else {
        Q::new(97, u128::from(HUNDREDTHS[n as usize - 1]))
    }
}

fn add(a: Q, b: Q) -> Q {
    let g = gcd(a.1, b.1);
    Q::new(a.0 * (b.1 / g) + b.0 * (a.1 / g), a.1 / g * b.1)
}

fn sub(a: Q, b: Q) -> Q {
    let g = gcd(a.1, b.1);
    Q::new(a.0 * (b.1 / g) - b.0 * (a.1 / g), a.1 / g * b.1)
}

/// The exact expected return of a book, in 10^-18 MINE, under a way of stepping off: `rule(seen)`
/// is whether to step off by hand standing on tread `seen`, all it can know. Each end of the
/// stair (it falls at a tread, or reaches the top, or the book leaves by hand) is settled by the
/// rules module itself; ends with the same return are summed first, so the chances telescope.
fn expected(bets: &[Bet], rule: &dyn Fn(u32) -> bool) -> Q {
    let g = &Evermore;
    let ret = |o: Vec<u8>| -> u128 { g.settle(bets, &o).unwrap().iter().sum() };
    let mut total = Q::new(0, 1);
    // Falls at k in (from, n]: chance reach(from) − reach(n), all returning `r`.
    let (mut from, mut r) = (0u32, ret(ladder_outcome(Some(1), None)));
    let close = |from: u32, to: u32, r: u128, total: &mut Q| {
        if r > 0 && to > from {
            *total = add(*total, Q::new(r, 1).mul(sub(reach(from), reach(to))));
        }
    };
    for n in 1..=TOP {
        // Standing on n - 1, the hand may step off: it leaves there.
        if n > 1 && rule(n - 1) {
            close(from, n - 1, r, &mut total);
            let back = ret(ladder_outcome(None, Some(n - 1)));
            return add(total, Q::new(back, 1).mul(reach(n - 1)));
        }
        let here = ret(ladder_outcome(Some(n), None));
        if here != r {
            close(from, n - 1, r, &mut total);
            (from, r) = (n - 1, here);
        }
    }
    close(from, TOP, r, &mut total);
    let top = ret(ladder_outcome(None, None));
    add(total, Q::new(top, 1).mul(reach(TOP)))
}

#[test]
fn every_way_of_stepping_off_returns_ninety_seven_hundredths_of_the_stake() {
    let s = 10u128.pow(18);
    // Each automatic tread, by itself.
    for n in 1..=TOP {
        let bets = [Bet {
            kind: u64::from(n),
            amount: s,
        }];
        assert_eq!(
            expected(&bets, &|_| false),
            Q::new(97 * s, 100),
            "tread {n}"
        );
    }
    // By hand, at a tread decided from what is seen: always a tread, so the same.
    for at in [1u32, 2, 7, 24, 78, 156, 232] {
        let bets = [Bet {
            kind: u64::from(TOP),
            amount: 3 * s,
        }];
        assert_eq!(
            expected(&bets, &|seen| seen >= at),
            Q::new(97 * 3 * s, 100),
            "by hand at {at}"
        );
    }
    // A book of several treads, then stepping off by hand: each bet leaves at its own or at the
    // hand's, whichever comes first.
    let bets = [
        Bet { kind: 3, amount: s },
        Bet {
            kind: 40,
            amount: 2 * s,
        },
        Bet {
            kind: TOP as u64,
            amount: 5 * s,
        },
    ];
    for at in [2u32, 10, 50, 200] {
        assert_eq!(
            expected(&bets, &|seen| seen >= at),
            Q::new(97 * 8 * s, 100),
            "a mixed book, by hand at {at}"
        );
    }
    // The quote credits exactly that: 3% of the stake, at acceptance.
    let q = round::quote(EVERMORE, &bets).unwrap();
    assert_eq!((q.cost, q.cost_frac), (8 * s * 3 / 100, 0));
    assert_eq!(q.most_stake, q.stake);
}

#[test]
fn the_chains_draw_gives_each_tread_its_exact_chance() {
    let g = &Evermore;
    // Treads 1, 2, 24 and 156 from 40,000 seeds each: the share that holds against A_(n-1)/A_n,
    // within five standard deviations, and the draw is a function of the seed alone.
    for n in [1u32, 2, 24, 156] {
        let p = f64::from(evermore::worth(n - 1).unwrap()) / f64::from(evermore::worth(n).unwrap());
        let trials = 40_000u32;
        let mut held = 0u32;
        for i in 0..trials {
            let mut seed = [0u8; 32];
            seed[..4].copy_from_slice(&i.to_be_bytes());
            seed[4..8].copy_from_slice(&n.to_be_bytes());
            let seed = mine_core::Hash::from(seed);
            let a = g.rung(n, &mut Draws::new(seed, 7, n)).unwrap();
            assert_eq!(a, g.rung(n, &mut Draws::new(seed, 7, n)).unwrap());
            held += u32::from(a);
        }
        let mean = f64::from(trials) * p;
        let sd = (f64::from(trials) * p * (1.0 - p)).sqrt();
        assert!(
            (f64::from(held) - mean).abs() < 5.0 * sd,
            "tread {n}: {held} held of {trials}, expected {mean:.0}"
        );
    }
    assert_eq!(
        g.rung(
            TOP + 1,
            &mut Draws::new(mine_core::Hash::from([0u8; 32]), 7, 1)
        ),
        None
    );
}

#[test]
fn the_exposure_is_every_books_best_together_and_each_end_is_within_it() {
    let g = &Evermore;
    let s = 10u128.pow(18);
    let books: Vec<Vec<Bet>> = vec![
        vec![Bet { kind: 6, amount: s }],
        vec![Bet {
            kind: u64::from(TOP),
            amount: 2 * s,
        }],
        vec![
            Bet {
                kind: 1,
                amount: 10 * s,
            },
            Bet {
                kind: 100,
                amount: s,
            },
        ],
    ];
    let refs: Vec<&[Bet]> = books.iter().map(|b| b.as_slice()).collect();
    let most: u128 = books
        .iter()
        .map(|b| round::quote_by(g, b).unwrap().max_profit)
        .sum();
    assert_eq!(round::exposure(g, &refs), Some(most));
    // A book's best at each end climbs with the end: the top is every book's best.
    for b in &books {
        let r = round::returns_on(g, b).unwrap();
        assert_eq!(r.len(), TOP as usize + 1);
        assert!(r.windows(2).all(|w| w[1] >= w[0]));
        assert_eq!(
            *r.last().unwrap(),
            round::quote_by(g, b).unwrap().max_profit + b.iter().map(|x| x.amount).sum::<u128>()
        );
    }
    // Each outcome reads back.
    for o in g.outcomes() {
        assert!(ladder_read(&o).is_some());
    }
}

#[test]
fn manual_and_automatic_stakes_are_independent_in_one_book() {
    let s = 10u128.pow(18);
    let book = [Bet { kind: 0, amount: s }, Bet { kind: 14, amount: s }];
    assert_eq!(
        Evermore.settle(&book, &ladder_outcome(Some(10), Some(5))),
        Some(vec![116 * s / 100, 0]),
        "stepping off the manual stake cannot take an automatic stake off early"
    );
    assert_eq!(
        Evermore.settle(&book, &ladder_outcome(Some(20), Some(5))),
        Some(vec![116 * s / 100, 151 * s / 100]),
        "an automatic stake continues after the manual stake leaves"
    );
    assert_eq!(
        Evermore.settle(&book, &ladder_outcome(Some(10), None)),
        Some(vec![0, 0]),
        "neither stake pays when the stair falls under both"
    );
}

#[test]
fn the_fall_bets_prices_are_proved_by_every_end_of_the_stair() {
    let s = 10u128.pow(18);
    let cat = Evermore.catalogue();
    assert_eq!(cat.len(), TOP as usize + 6);
    let cases = [
        (234, 0, 14, 271, 233, 7_550),
        (235, 0, 24, 185, 69, 2_030),
        (236, 24, 55, 338, 31_267, 1_031_240),
        (237, 55, 78, 1_029, 308_993, 10_190_480),
        (238, 78, 156, 1_114, 15_168_347, 504_509_000),
    ];
    let chance = |n: u32| {
        if n == 0 {
            BigRational::from_integer(BigInt::from(1))
        } else {
            BigRational::new(BigInt::from(97), BigInt::from(evermore::worth(n).unwrap()))
        }
    };
    for (kind, lo, hi, back, cost_num, cost_den) in cases {
        let bet = [Bet { kind, amount: s }];
        let entry = cat.iter().find(|entry| entry.kind == kind).unwrap();
        assert_eq!(Q::new(entry.edge.num, entry.edge.den), Q::new(cost_num, cost_den));
        let mut expected = BigRational::zero();
        for fell in 1..=TOP {
            let returned = Evermore
                .settle(&bet, &ladder_outcome(Some(fell), None))
                .unwrap()[0];
            assert_eq!(
                returned,
                if fell > lo && fell <= hi { s * back / 100 } else { 0 },
                "bet {kind}, fall {fell}"
            );
            expected += (chance(fell - 1) - chance(fell)) * BigInt::from(returned);
        }
        let top = Evermore.settle(&bet, &ladder_outcome(None, None)).unwrap()[0];
        expected += chance(TOP) * BigInt::from(top);
        assert_eq!(
            BigRational::from_integer(BigInt::from(s)) - expected,
            BigRational::new(BigInt::from(s * cost_num), BigInt::from(cost_den)),
            "bet {kind}: the catalogue C is the exact cost"
        );
    }
}
