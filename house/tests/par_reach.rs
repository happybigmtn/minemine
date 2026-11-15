//! Reach's par sheet (`docs/build/par/reach.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 106; the draw's search by halves, walked whole in
//! exact fractions, gives every reach `r` its chance `98 / (r (r+1))`; so every island is reached
//! with chance `98 / M` and returns `0.98` per unit; every reach settles every island through the
//! rules module itself; and the seed's draws have the law's chances.

use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::reach::{self, FLOOR, ISLANDS, TOP};
use mine_house::games::{self, Bet, REACH};
use mine_house::round;
use mine_kernel::MINE;
use std::path::PathBuf;

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// An exact fraction, kept reduced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Q(u128, u128);

impl Q {
    fn new(n: u128, d: u128) -> Q {
        let g = gcd(n, d).max(1);
        Q(n / g, d / g)
    }
    fn mul(self, o: Q) -> Q {
        let a = Q::new(self.0, o.1);
        let b = Q::new(o.0, self.1);
        Q::new(a.0 * b.0, a.1 * b.1)
    }
    fn add(self, o: Q) -> Q {
        let g = gcd(self.1, o.1);
        Q::new(self.0 * (o.1 / g) + o.0 * (self.1 / g), self.1 / g * o.1)
    }
}

fn frac(s: &str) -> Q {
    let (n, d) = s.trim().split_once('/').expect("a fraction");
    Q::new(n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

struct Row {
    kind: u64,
    pays: Q,
    chance: Q,
    ret: Q,
    c: Q,
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/reach.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/reach.md");
    let body = text
        .split("<!-- par:reach:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:reach:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with("| ×"))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let (p, q) = c[3].split_once(':').unwrap();
            Row {
                kind: c[2].parse().unwrap(),
                pays: Q::new(p.parse().unwrap(), q.parse().unwrap()),
                chance: frac(c[4]),
                ret: frac(c[5]),
                c: frac(c[6]),
            }
        })
        .collect()
}

/// The exact chance of each reach, by walking the draw's search whole: the chance of each branch
/// multiplied along the path to every leaf. Index `r - FLOOR`; the top is the last.
fn leaves() -> Vec<Q> {
    let mut out = vec![Q(0, 1); (TOP - FLOOR + 1) as usize];
    let top = Q::new(u128::from(FLOOR), u128::from(TOP));
    out[(TOP - FLOOR) as usize] = top;
    // The search below the top, by hand: an explicit stack of (lo, hi, chance so far).
    let mut stack = vec![(
        u128::from(FLOOR),
        u128::from(TOP),
        Q::new(u128::from(TOP - FLOOR), u128::from(TOP)),
    )];
    while let Some((lo, hi, p)) = stack.pop() {
        if hi - lo == 1 {
            out[(lo - u128::from(FLOOR)) as usize] = p;
            continue;
        }
        let mid = (lo + hi) / 2;
        let n = mid * (hi - lo);
        let up = lo * (hi - mid);
        assert!(up < n && up > 0, "every branch can go either way");
        stack.push((mid, hi, p.mul(Q::new(up, n))));
        stack.push((lo, mid, p.mul(Q::new(n - up, n))));
    }
    out
}

#[test]
fn the_search_gives_every_reach_its_exact_chance() {
    let l = leaves();
    for r in FLOOR..TOP {
        let want = Q::new(98, u128::from(r) * u128::from(r + 1));
        assert_eq!(l[(r - FLOOR) as usize], want, "reach {r}");
    }
    assert_eq!(l[(TOP - FLOOR) as usize], Q::new(98, u128::from(TOP)));
    // They sum to one, and the chance of reaching x or beyond is 98/x for every x.
    let mut beyond = Q(0, 1);
    for r in (FLOOR..=TOP).rev() {
        beyond = beyond.add(l[(r - FLOOR) as usize]);
        assert_eq!(beyond, Q::new(98, u128::from(r)), "at or beyond {r}");
    }
    assert_eq!(beyond, Q(1, 1));
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_law() {
    let rows = sheet();
    assert_eq!(rows.len(), 9);
    let game = games::game(REACH).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 355);
    for row in &rows {
        let e = cat
            .iter()
            .find(|e| e.kind == row.kind)
            .expect("a row's island");
        let (p, q) = e.ratio.unwrap();
        assert_eq!(Q::new(p, q), row.pays, "{}", e.label);
        assert_eq!(Q::new(e.edge.num, e.edge.den), row.c);
        assert_eq!(row.chance, Q::new(98, u128::from(row.kind)));
        assert_eq!(row.chance.mul(Q::new(u128::from(row.kind), 100)), row.ret);
        assert_eq!(row.ret.add(row.c), Q(1, 1));
    }
    // Every island: its payout is its multiple less one, its edge 2%, and the walked law reaches
    // it with chance 98/M, so it returns 49/50 per unit.
    let l = leaves();
    let mut beyond = vec![Q(0, 1); l.len() + 1];
    for i in (0..l.len()).rev() {
        beyond[i] = beyond[i + 1].add(l[i]);
    }
    for e in &cat {
        let m = e.kind as u32;
        assert!(reach::is_island(e.kind));
        let (p, q) = e.ratio.unwrap();
        assert_eq!(
            Q::new(p, q),
            Q::new(u128::from(m) - 100, 100),
            "{}",
            e.label
        );
        assert_eq!((e.edge.num, e.edge.den), (2, 100));
        let reached = beyond[(m - FLOOR) as usize];
        assert_eq!(reached, Q::new(98, u128::from(m)));
        assert_eq!(reached.mul(Q::new(u128::from(m), 100)), Q::new(49, 50));
        assert_eq!(
            e.pays + 1,
            (u128::from(m)).div_ceil(100).max(2),
            "{}",
            e.label
        );
    }
}

#[test]
fn every_reach_settles_every_island_through_the_rules_module() {
    let game = games::game(REACH).unwrap();
    // A book of every island at 1 MINE: at each reach, exactly the islands at or below it pay.
    let bets: Vec<Bet> = ISLANDS
        .iter()
        .map(|&m| Bet {
            kind: u64::from(m),
            amount: MINE,
        })
        .collect();
    for r in FLOOR..=TOP {
        let back = game.settle(&bets, &r.to_be_bytes()).unwrap();
        for (b, got) in bets.iter().zip(&back) {
            let want = if u64::from(r) >= b.kind {
                MINE * u128::from(b.kind) / 100
            } else {
                0
            };
            assert_eq!(*got, want, "reach {r}, island {}", b.kind);
        }
    }
    assert!(game.settle(&bets, &(FLOOR - 1).to_be_bytes()).is_none());
    assert!(game.settle(&bets, &(TOP + 1).to_be_bytes()).is_none());
    assert!(game.settle(&bets, &[0, 0, 1]).is_none());
    // A bet on a multiple that is no island is refused whole.
    assert!(round::quote(
        REACH,
        &[Bet {
            kind: 201,
            amount: MINE
        }]
    )
    .is_err());
}

#[test]
fn the_worst_case_is_every_island_of_the_book_reached() {
    let game = games::game(REACH).unwrap();
    let bets = [
        Bet {
            kind: 150,
            amount: MINE,
        },
        Bet {
            kind: 1_000,
            amount: 2 * MINE,
        },
        Bet {
            kind: 10_000,
            amount: MINE,
        },
    ];
    let w = game.worst(&bets).unwrap();
    assert_eq!(w.most_stake, 4 * MINE);
    assert_eq!(
        w.max_profit,
        MINE * 3 / 2 + 20 * MINE + 100 * MINE - 4 * MINE
    );
    let q = round::quote(REACH, &bets).unwrap();
    assert_eq!(q.cost, 4 * MINE / 50);
}

#[test]
fn the_seeds_draws_have_the_laws_chances() {
    // 200,000 reaches from the chain's own draw: the share at or beyond ×1.01, ×2 and ×10 within
    // five standard errors of 98/M.
    let n = 200_000u32;
    let mut at = [0u32; 3];
    let marks = [101u32, 200, 1_000];
    for i in 0..n {
        let seed = keccak256(&i.to_be_bytes());
        let r = reach::draw_reach(&mut Draws::new(seed, u64::from(i), 0));
        assert!((FLOOR..=TOP).contains(&r));
        for (k, m) in marks.iter().enumerate() {
            if r >= *m {
                at[k] += 1;
            }
        }
    }
    for (k, m) in marks.iter().enumerate() {
        let p = 98.0 / f64::from(*m);
        let got = f64::from(at[k]) / f64::from(n);
        let se = (p * (1.0 - p) / f64::from(n)).sqrt();
        assert!((got - p).abs() < 5.0 * se, "×{}: {got} against {p}", m);
    }
}
