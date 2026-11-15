//! Equinox's par sheet (`docs/build/par/equinox.md`) against the chain: the ladder worked out
//! again from 196^k; every row's return and exact C equal the catalogue of game 109; every bet
//! proved by enumerating every run of flips through the rules module; every ride's C; and, for
//! single bets at every rung and for mixed books, the best and the worst policy over every TAKE and
//! every ride solved exactly, each crediting C equal to the house's exact expectation: E[returned]
//! plus E[C credited] equals the stake. Then the round through `Game::open` and `Game::act` from real seeds:
//! flips drawn at the step that shows them, the ride's C in the step's charges.

use mine_core::keccak256;
use mine_edge_rules::law::Frac;
use mine_house::draw::Draws;
use mine_house::games::equinox::{
    self, replay, ride_edge, Disc, Fate, DAY, END, FLIP, HUNDREDTHS, NIGHT, RIDE_DAY, RIDE_NIGHT,
    TAKE, TAKE_MARK, TOP,
};
use mine_house::games::{self, Bet, EQUINOX};
use mine_house::{round, Step, Timeout};
use mine_kernel::MINE;
use std::path::PathBuf;

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// An exact non-negative fraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rat(u128, u128);

impl Rat {
    fn new(n: u128, d: u128) -> Rat {
        let g = gcd(n, d).max(1);
        Rat(n / g, d / g)
    }
    fn add(self, o: Rat) -> Rat {
        let g = gcd(self.1, o.1);
        let d = self.1 / g * o.1;
        Rat::new(self.0 * (d / self.1) + o.0 * (d / o.1), d)
    }
    fn half(self) -> Rat {
        if self.0.is_multiple_of(2) {
            Rat(self.0 / 2, self.1)
        } else {
            Rat::new(self.0, self.1 * 2)
        }
    }
    fn of(amount: u128, f: Frac) -> Rat {
        let g = gcd(amount, f.den);
        Rat::new((amount / g) * f.num, f.den / g)
    }
}

fn frac(s: &str) -> (u128, u128) {
    let (n, d) = s.trim().split_once('/').expect("a fraction");
    (n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

fn table(name: &str) -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/equinox.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/equinox.md");
    let body = text
        .split(&format!("<!-- par:{name}:start -->"))
        .nth(1)
        .unwrap()
        .split(&format!("<!-- par:{name}:end -->"))
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| ---") && l.contains('/'))
        .map(|l| l.split('|').map(|c| c.trim().to_string()).collect())
        .collect()
}

fn hundredths(s: &str) -> u128 {
    let (w, c) = s.split_once('.').unwrap();
    w.parse::<u128>().unwrap() * 100 + c.parse::<u128>().unwrap()
}

#[test]
fn the_ladder_is_196_to_the_k_to_the_hundredth_rounded_down() {
    let mut p: u128 = 1;
    for k in 1..=TOP {
        p *= 196;
        let m = p / 100u128.pow(u32::from(k) - 1);
        assert_eq!(HUNDREDTHS[usize::from(k) - 1], m, "rung {k}");
        assert!(m * 100u128.pow(u32::from(k) - 1) <= p);
    }
    assert!(HUNDREDTHS[usize::from(TOP) - 1] < 100_000, "within 1,000x");
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = table("equinox");
    assert_eq!(rows.len(), 10);
    let game = games::game(EQUINOX).unwrap();
    let cat = game.catalogue();
    assert_eq!(cat.len(), 20);
    for (i, row) in rows.iter().enumerate() {
        let k = (i + 1) as u8;
        assert_eq!(row[1], format!("DAY {k} · NIGHT {k}"));
        assert_eq!(row[2], format!("{k} · {}", 10 + k));
        let m = hundredths(&row[3]);
        assert_eq!(m, HUNDREDTHS[i]);
        assert_eq!(frac(&row[4]), (1, 1u128 << k));
        let ret = frac(&row[5]);
        let c = frac(&row[6]);
        for kind in [u64::from(k), 10 + u64::from(k)] {
            let e = cat.iter().find(|e| e.kind == kind).expect("the row's bet");
            assert_eq!(e.wager, "equinox");
            assert_eq!((e.edge.num, e.edge.den), c, "{}", e.label);
            let g = gcd(m - 100, 100);
            assert_eq!(e.ratio, Some(((m - 100) / g, 100 / g)));
            // Any bet may be ridden to the top.
            assert_eq!(e.pays, 836);
            // Every run of k flips through the rules module, each with chance 1/2^k: a run that
            // reaches the rung is taken there (TAKE, or at the top by itself).
            let face = if kind <= 10 { DAY } else { NIGHT };
            let bets = [Bet { kind, amount: MINE }];
            let mut back = 0u128;
            for run in 0..(1u32 << k) {
                let mut shown = Vec::new();
                for f in 0..k {
                    let flip = ((run >> f) & 1) as u8;
                    shown.push(flip);
                    if flip != face {
                        break;
                    }
                }
                let d = replay(&bets, &shown).unwrap();
                if d.waiting() {
                    shown.push(TAKE_MARK + TAKE);
                }
                shown.push(END);
                back += game.settle(&bets, &shown).unwrap()[0];
            }
            let got = Rat::new(back, MINE << k);
            assert_eq!((got.0, got.1), ret, "{}", e.label);
            assert_eq!(
                Rat::new((MINE << k) - back, MINE << k),
                Rat(c.0, c.1),
                "{}: C by enumeration",
                e.label
            );
        }
    }
    let rides = table("equinox-ride");
    assert_eq!(rides.len(), 9);
    for (i, row) in rides.iter().enumerate() {
        let j = (i + 1) as u8;
        assert_eq!(row[1], format!("{j} to {}", j + 1));
        assert_eq!(hundredths(&row[2]), HUNDREDTHS[i]);
        assert_eq!(hundredths(&row[3]), HUNDREDTHS[i + 1]);
        let f = ride_edge(j).unwrap();
        assert_eq!((f.num, f.den), frac(&row[4]));
        // Worth now = half the worth after, plus the C: the flip is fair once its C is paid.
        assert_eq!(
            Rat::new(HUNDREDTHS[i], 100),
            Rat::new(HUNDREDTHS[i + 1], 200).add(Rat(f.num, f.den))
        );
    }
}

/// The least and the most a book can come to from what it has shown, over every policy: the
/// expected return plus the expected C still to be credited, exactly.
fn solve(bets: &[Bet], shown: &mut Vec<u8>, depth: usize) -> (Rat, Rat) {
    let game = games::game(EQUINOX).unwrap();
    let d = replay(bets, shown).expect("a round the rules replay");
    if d.done() {
        shown.push(END);
        let r: u128 = game.settle(bets, shown).unwrap().iter().sum();
        shown.pop();
        return (Rat::new(r, 1), Rat::new(r, 1));
    }
    assert!(depth < 40, "a round ends");
    if !d.waiting() {
        // A flip: each face with chance 1/2.
        let mut lo = Rat(0, 1);
        let mut hi = Rat(0, 1);
        for f in [DAY, NIGHT] {
            shown.push(f);
            let (a, b) = solve(bets, shown, depth + 1);
            shown.pop();
            lo = lo.add(a.half());
            hi = hi.add(b.half());
        }
        return (lo, hi);
    }
    let mut best: Option<(Rat, Rat)> = None;
    for choice in [TAKE, RIDE_DAY, RIDE_NIGHT] {
        assert_eq!(
            game.raise(bets, 0, shown, choice),
            Ok(0),
            "a choice adds no stake"
        );
        let mut c = Rat(0, 1);
        if choice != TAKE {
            let mut e = d.clone();
            for ch in e
                .ride(if choice == RIDE_DAY { DAY } else { NIGHT })
                .unwrap()
            {
                c = c.add(Rat::of(ch.amount, ch.edge));
            }
        }
        shown.push(TAKE_MARK + choice);
        let (a, b) = solve(bets, shown, depth + 1);
        shown.pop();
        let (a, b) = (a.add(c), b.add(c));
        best = Some(match best {
            None => (a, b),
            Some((lo, hi)) => (
                if a.0 * lo.1 < lo.0 * a.1 { a } else { lo },
                if b.0 * hi.1 > hi.0 * b.1 { b } else { hi },
            ),
        });
    }
    best.unwrap()
}

fn proves(book: &[(u64, u128)]) {
    let bets: Vec<Bet> = book
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let q = round::quote(EQUINOX, &bets).unwrap();
    let game = games::game(EQUINOX).unwrap();
    let mut at_acceptance = Rat(0, 1);
    for ch in game.charges(&bets) {
        at_acceptance = at_acceptance.add(Rat::of(ch.amount, ch.edge));
    }
    // The quote holds the same C, rounded down once to 10^-18 of a unit.
    assert_eq!(q.cost, at_acceptance.0 / at_acceptance.1);
    let (lo, hi) = solve(&bets, &mut Vec::new(), 0);
    let staked = Rat::new(q.stake, 1);
    assert_eq!(lo.add(at_acceptance), staked, "the worst policy, {book:?}");
    assert_eq!(hi.add(at_acceptance), staked, "the best policy, {book:?}");
}

#[test]
fn every_policy_credits_exactly_the_expected_cost() {
    for k in 1..=20u64 {
        proves(&[(k, MINE)]);
    }
    // Mixed books: both faces, a bet riding on while another waits, the top among them.
    proves(&[(1, MINE), (11, MINE)]);
    proves(&[(1, MINE), (3, 2 * MINE)]);
    proves(&[(2, MINE / 10), (11, 5 * MINE), (10, MINE)]);
    proves(&[(1, MINE), (11, MINE), (3, MINE), (12, MINE)]);
}

#[test]
fn a_book_earns_its_bets_c_and_reserves_one_face_at_the_top() {
    // The sheet's example: DAY 1, NIGHT 1, DAY 3 and NIGHT 2 at 1 MINE each.
    let bets = [
        Bet {
            kind: 1,
            amount: MINE,
        },
        Bet {
            kind: 11,
            amount: MINE,
        },
        Bet {
            kind: 3,
            amount: MINE,
        },
        Bet {
            kind: 12,
            amount: MINE,
        },
    ];
    let q = round::quote(EQUINOX, &bets).unwrap();
    assert_eq!(q.cost, MINE * 14 / 100);
    assert_eq!(q.cost_frac, 0);
    assert!(q.long, "a ride can pass 100 times");
    assert_eq!(q.most_stake, 4 * MINE);
    assert_eq!(q.max_profit, 2 * MINE * 83_668 / 100 - 4 * MINE);
    assert_eq!(
        round::quote(
            EQUINOX,
            &[Bet {
                kind: 21,
                amount: MINE
            }]
        )
        .unwrap_err(),
        "house/no-such-bet"
    );
    assert_eq!(
        round::quote(
            EQUINOX,
            &[Bet {
                kind: 0,
                amount: MINE
            }]
        )
        .unwrap_err(),
        "house/no-such-bet"
    );
}

#[test]
fn rounds_from_real_seeds_draw_each_flip_at_its_step() {
    let game = games::game(EQUINOX).unwrap();
    let bets = [
        Bet {
            kind: 1,
            amount: MINE,
        },
        Bet {
            kind: 3,
            amount: MINE,
        },
    ];
    let (mut days, mut flips, mut rides, mut ended) = (0u64, 0u64, 0u64, 0u64);
    for r in 0..4_000u64 {
        let seed = |s: u32| {
            keccak256(
                &[
                    b"draupnir/equinox/par".as_slice(),
                    &r.to_be_bytes(),
                    &s.to_be_bytes(),
                ]
                .concat(),
            )
        };
        let mut step = game.open(&bets, &mut Draws::new(seed(0), r, 0)).unwrap();
        let mut s = 1u32;
        loop {
            match step {
                Step::Done { outcome, returns } => {
                    assert_eq!(outcome.last(), Some(&END));
                    assert_eq!(game.settle(&bets, &outcome), Some(returns));
                    for b in &outcome[..outcome.len() - 1] {
                        if *b <= NIGHT {
                            flips += 1;
                            days += u64::from(*b == DAY);
                        }
                    }
                    ended += 1;
                    break;
                }
                Step::Open { shown, charges } => {
                    let d: Disc = replay(&bets, &shown).unwrap();
                    // No flip still to come is in what is shown.
                    assert!(d.ride_due || d.waiting());
                    let choice = if d.ride_due {
                        assert_eq!(game.timeout(&bets, &shown), Timeout::Choose(FLIP));
                        assert_eq!(game.wait_ms(&bets, &shown), 1);
                        FLIP
                    } else {
                        assert!(charges.is_empty());
                        assert_eq!(game.timeout(&bets, &shown), Timeout::Choose(TAKE));
                        // Ride the first time, on the face the round number names; then take.
                        if shown.iter().any(|b| *b >= TAKE_MARK) {
                            TAKE
                        } else if r % 2 == 0 {
                            RIDE_DAY
                        } else {
                            RIDE_NIGHT
                        }
                    };
                    if choice == RIDE_DAY || choice == RIDE_NIGHT {
                        rides += 1;
                    }
                    assert_eq!(game.raise(&bets, 0, &shown, choice), Ok(0));
                    assert_eq!(game.raise(&bets, 0, &shown, 9), Err("house/not-now"));
                    step = game
                        .act(&bets, 0, &shown, choice, &mut Draws::new(seed(s), r, s))
                        .unwrap();
                    if let (
                        RIDE_DAY | RIDE_NIGHT,
                        Step::Open {
                            charges,
                            shown: after,
                        },
                    ) = (choice, &step)
                    {
                        // The ride's C, on each bet just reached, before its flip is drawn.
                        assert_eq!(after.last(), Some(&(TAKE_MARK + choice)));
                        let reached = d.lamps.iter().filter(|l| l.fate == Fate::Reached).count();
                        assert_eq!(charges.len(), reached);
                        for c in charges {
                            assert_eq!(Some(c.edge), ride_edge(1));
                        }
                    }
                    s += 1;
                }
            }
        }
    }
    assert_eq!(ended, 4_000);
    assert!(rides > 1_000);
    // The faces fall evenly: within four standard deviations of half.
    let sd = (flips as f64 / 4.0).sqrt();
    assert!(
        (days as f64 - flips as f64 / 2.0).abs() < 4.0 * sd,
        "{days} of {flips}"
    );
    assert_eq!(equinox::worth(TOP + 1), None);
}
