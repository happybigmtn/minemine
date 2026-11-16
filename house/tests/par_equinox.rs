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
    // The ladder's twenty and the two struck kinds (below).
    assert_eq!(cat.len(), 22);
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

// ---------------------------------------------------------------------------------------------
// The struck flip (MECHANICS 3.10; the par sheet's "The struck flip"): DAY STRUCK 101 and NIGHT
// STRUCK 111 under the game's one lightning table.

#[path = "support/lightning.rs"]
mod lightning;

use mine_house::games::equinox::{
    struck_ride_edge, STRUCK_DAY, STRUCK_HUNDREDTHS, STRUCK_NIGHT, STRUCK_TOP, TEMPERS,
};
use mine_house::rules;
use num_rational::BigRational;
use num_traits::Zero;

fn big(n: u128, d: u128) -> BigRational {
    lightning::q(n, d)
}

#[test]
fn the_struck_ladder_is_171_then_196_hundredths_rounded_down_to_the_last_within_1000_at_x5() {
    let mut s = 171u128;
    for k in 1..=STRUCK_TOP {
        assert_eq!(STRUCK_HUNDREDTHS[usize::from(k) - 1], s, "rung {k}");
        s = s * 196 / 100;
    }
    let top = STRUCK_HUNDREDTHS[usize::from(STRUCK_TOP) - 1];
    let largest = u128::from(TEMPERS[0].largest());
    assert_eq!(largest, 5);
    assert!(largest * top <= 100_000, "rung 8 at x5 within 1,000 times");
    assert!(largest * s > 100_000, "rung 9 at x5 would pass it");
}

#[test]
fn the_struck_rows_of_the_par_sheet_are_the_chains_catalogue_and_its_enumeration() {
    let game = games::game(EQUINOX).unwrap();
    // The table: chance, multiples and weights, from the sheet.
    let strike = table("equinox-strike");
    assert_eq!(strike.len(), 5);
    let law = lightning::strike_law(&TEMPERS[0]);
    for (row, (m, p)) in strike.iter().zip(&law) {
        assert!(row[1].starts_with(&m.to_string()), "{row:?}");
        let (n, d) = frac(&row[3]);
        assert_eq!(*p, big(n, d), "the chance of x{m}");
        assert_eq!(hundredths(&row[4]), 171 * u128::from(*m));
    }
    for ((m, w), row) in TEMPERS[0].multiples.iter().zip(&strike[1..]) {
        assert_eq!(row[2], w.to_string(), "the weight of x{m}");
    }
    assert_eq!(game.tempers(), &TEMPERS);
    assert_eq!(TEMPERS[0].chance, (2, 25));
    assert_eq!(lightning::mean(&TEMPERS[0]), big(57, 50));
    let e = TEMPERS[0].mean();
    assert_eq!(big(e.num, e.den), big(57, 50));
    assert_eq!(rules::lightning_ok(game), Ok(()));

    let rows = table("equinox-struck");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row[1], "DAY STRUCK · NIGHT STRUCK");
    assert_eq!(row[2], "101 · 111");
    assert_eq!(hundredths(&row[3]), 171);
    assert_eq!(frac(&row[4]), (1, 2));
    let ret = frac(&row[5]);
    let c = frac(&row[6]);
    assert_eq!(c, (253, 10_000));
    let cat = game.catalogue();
    for (kind, face) in [(STRUCK_DAY, DAY), (STRUCK_NIGHT, NIGHT)] {
        let e = cat.iter().find(|e| e.kind == kind).expect("the struck row");
        assert_eq!(e.wager, "equinox-struck");
        assert_eq!((e.edge.num, e.edge.den), c, "{}", e.label);
        assert_eq!(e.ratio, Some((71, 100)));
        assert_eq!(e.pays, 189, "rung 8, x189.57, rounded up");
        assert!(rules::top_struck(e.pays, &TEMPERS[0]) <= 1_000);
        assert_eq!(game.temper(kind), Some(0));
        // Every flip, taken at once, under every strike, through the function the chain pays by.
        let bets = [Bet {
            kind,
            amount: 100 * MINE,
        }];
        let flips: Vec<(Vec<u8>, BigRational)> = [DAY, NIGHT]
            .into_iter()
            .map(|f| {
                let outcome = if f == face {
                    vec![f, TAKE_MARK + TAKE, END]
                } else {
                    vec![f, END]
                };
                (outcome, big(1, 2))
            })
            .collect();
        let per_unit = lightning::per_unit(game, &bets, &flips);
        assert_eq!(per_unit, big(c.0, c.1), "{}: C by enumeration", e.label);
        assert_eq!(
            lightning::expected_cost(game, &bets, &flips),
            lightning::expected_cost_closed(game, &bets, &flips),
            "the strike's independence from the flip"
        );
        assert_eq!(
            big(100 * MINE, 1) - lightning::expected_cost(game, &bets, &flips),
            big(100 * MINE, 1) * big(ret.0, ret.1)
        );
        // The ladder's own rows keep no temper.
        for k in 1..=20u64 {
            assert_eq!(game.temper(k), None);
        }
    }

    let rides = table("equinox-struck-ride");
    assert_eq!(rides.len(), usize::from(STRUCK_TOP) - 1);
    for (i, row) in rides.iter().enumerate() {
        let j = (i + 1) as u8;
        assert_eq!(row[1], format!("{j} to {}", j + 1));
        assert_eq!(hundredths(&row[2]), STRUCK_HUNDREDTHS[i]);
        assert_eq!(hundredths(&row[3]), STRUCK_HUNDREDTHS[i + 1]);
        assert_eq!(hundredths(&row[6]), 5 * STRUCK_HUNDREDTHS[i + 1]);
        for m in [1u32, 2, 3, 4, 5] {
            let f = struck_ride_edge(j, m).unwrap();
            if m == 1 {
                assert_eq!((f.num, f.den), frac(&row[4]));
            }
            // At every multiple, worth now = half the worth after, plus the ride's C.
            let mm = u128::from(m);
            assert_eq!(
                big(mm * STRUCK_HUNDREDTHS[i], 100),
                big(mm * STRUCK_HUNDREDTHS[i + 1], 200) + big(f.num, f.den),
                "rung {j} at x{m}"
            );
        }
    }
    assert_eq!(
        struck_ride_edge(STRUCK_TOP, 5),
        None,
        "no ride from the top"
    );
}

/// The least and the most a book can come to under a given strike from what it has shown, over
/// every policy: its return (struck, by `round::settle_struck`) plus every ride's C still to come,
/// each ride's charges taken from `Game::act` with the strike in its draws.
fn solve_struck(
    bets: &[Bet],
    shown: &mut Vec<u8>,
    strikes: &[u32],
    depth: usize,
) -> (BigRational, BigRational) {
    let game = games::game(EQUINOX).unwrap();
    let d = replay(bets, shown).expect("a round the rules replay");
    if d.done() {
        shown.push(END);
        let s = round::settle_struck(game, bets, shown, strikes).unwrap();
        shown.pop();
        let r = big(s.returned(), 1);
        return (r.clone(), r);
    }
    assert!(depth < 60, "a round ends");
    if !d.waiting() {
        let (mut lo, mut hi) = (BigRational::zero(), BigRational::zero());
        for f in [DAY, NIGHT] {
            shown.push(f);
            let (a, b) = solve_struck(bets, shown, strikes, depth + 1);
            shown.pop();
            lo += a * big(1, 2);
            hi += b * big(1, 2);
        }
        return (lo, hi);
    }
    let mut best: Option<(BigRational, BigRational)> = None;
    for choice in [TAKE, RIDE_DAY, RIDE_NIGHT] {
        assert_eq!(
            game.raise(bets, 0, shown, choice),
            Ok(0),
            "a choice adds no stake"
        );
        let mut c = BigRational::zero();
        if choice != TAKE {
            let seed = keccak256(b"draupnir/equinox/struck/solve");
            let step = game
                .act(
                    bets,
                    0,
                    shown,
                    choice,
                    &mut Draws::new(seed, 1, 1).with_strikes(strikes),
                )
                .expect("a ride the round takes");
            let Step::Open {
                charges,
                shown: after,
            } = step
            else {
                panic!("a ride waits for its flip");
            };
            assert_eq!(after.last(), Some(&(TAKE_MARK + choice)));
            for ch in charges {
                c += big(ch.amount, 1) * big(ch.edge.num, ch.edge.den);
            }
        }
        shown.push(TAKE_MARK + choice);
        let (a, b) = solve_struck(bets, shown, strikes, depth + 1);
        shown.pop();
        let (a, b) = (a + c.clone(), b + c);
        best = Some(match best {
            None => (a, b),
            Some((lo, hi)) => (if a < lo { a } else { lo }, if b > hi { b } else { hi }),
        });
    }
    best.unwrap()
}

/// Every policy under every strike, summed over the strike law, plus the C at acceptance, is the
/// stake exactly.
fn proves_struck(book: &[(u64, u128)]) {
    let game = games::game(EQUINOX).unwrap();
    let bets: Vec<Bet> = book
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let mut at_acceptance = BigRational::zero();
    for ch in game.charges(&bets) {
        at_acceptance += big(ch.amount, 1) * big(ch.edge.num, ch.edge.den);
    }
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    let (mut lo, mut hi) = (BigRational::zero(), BigRational::zero());
    for (strikes, p) in lightning::strikes(game) {
        let (a, b) = solve_struck(&bets, &mut Vec::new(), &strikes, 0);
        // Under one strike every policy is worth the same: the ride is fair once its C is paid.
        assert_eq!(a, b, "{book:?} at {strikes:?}");
        lo += p.clone() * a;
        hi += p * b;
    }
    assert_eq!(
        lo + at_acceptance.clone(),
        big(stake, 1),
        "the worst policy, {book:?}"
    );
    assert_eq!(
        hi + at_acceptance,
        big(stake, 1),
        "the best policy, {book:?}"
    );
}

#[test]
fn every_policy_under_every_strike_credits_exactly_the_expected_cost() {
    proves_struck(&[(STRUCK_DAY, MINE)]);
    proves_struck(&[(STRUCK_NIGHT, 3 * MINE)]);
    proves_struck(&[(STRUCK_DAY, MINE), (STRUCK_NIGHT, MINE)]);
    // Beside the ladder: a calm bet that reaches and rides with a struck one, its rides not
    // multiplied; a calm bet riding on to a higher rung of its own while the struck one waits.
    proves_struck(&[(STRUCK_DAY, 2 * MINE), (1, MINE)]);
    proves_struck(&[(STRUCK_DAY, MINE), (3, MINE), (11, MINE)]);
    proves_struck(&[
        (STRUCK_NIGHT, MINE / 10),
        (12, MINE),
        (STRUCK_DAY, 5 * MINE),
    ]);
}

#[test]
fn a_struck_book_reserves_its_struck_worst_and_a_mixed_one_is_over_reserved() {
    let one = |kind, amount| Bet { kind, amount };
    // A struck bet alone: x5 at rung 8.
    let q = round::quote(EQUINOX, &[one(STRUCK_DAY, MINE)]).unwrap();
    assert_eq!(q.cost, MINE * 253 / 10_000);
    assert_eq!(q.cost_frac, 0);
    assert!(q.long);
    assert_eq!(q.most_stake, MINE);
    assert_eq!(q.max_profit, 5 * MINE * 18_957 / 100 - MINE);
    // Both faces: only one can win.
    let q = round::quote(
        EQUINOX,
        &[one(STRUCK_DAY, MINE), one(STRUCK_NIGHT, 2 * MINE)],
    )
    .unwrap();
    assert_eq!(q.max_profit, 5 * 2 * MINE * 18_957 / 100 - 3 * MINE);
    // The interface's bound for a round of many steps multiplies the ladder's bets by 5 too: a
    // book with a large calm part is refused by the 1,000-times bound on the whole book ...
    assert_eq!(
        round::quote(EQUINOX, &[one(1, MINE), one(STRUCK_DAY, MINE)]).unwrap_err(),
        "house/stake"
    );
    assert_eq!(
        round::quote(EQUINOX, &[one(1, MINE), one(STRUCK_NIGHT, MINE)]).unwrap_err(),
        "house/stake"
    );
    // ... and one with a small calm part is taken, over-reserved: its true worst is DAY 1 ridden
    // to x836.68 beside DAY STRUCK at x947.85, below what is reserved.
    let book = [one(STRUCK_DAY, 100 * MINE), one(1, MINE / 10)];
    let q = round::quote(EQUINOX, &book).unwrap();
    let truly = 5 * 100 * MINE * 18_957 / 100 + MINE / 10 * 83_668 / 100 - q.stake;
    let reserved = 5 * (100 * MINE * 18_957 / 100 + MINE / 10 * 83_668 / 100) - q.stake;
    assert_eq!(q.max_profit, reserved);
    assert!(q.max_profit > truly);
    // The ladder's books are as they were.
    let q = round::quote(
        EQUINOX,
        &[one(1, MINE), one(11, MINE), one(3, MINE), one(12, MINE)],
    )
    .unwrap();
    assert_eq!(q.max_profit, 2 * MINE * 83_668 / 100 - 4 * MINE);
}

#[test]
fn struck_rounds_from_real_seeds_carry_their_strike_into_every_ride() {
    let game = games::game(EQUINOX).unwrap();
    let bets = [
        Bet {
            kind: STRUCK_DAY,
            amount: MINE,
        },
        Bet {
            kind: 1,
            amount: MINE,
        },
    ];
    let mut seen = [0u64; 6];
    let (mut struck_rides, mut wins_struck) = (0u64, 0u64);
    let n = 12_500u64;
    for r in 0..n {
        let seed = |s: u32| {
            keccak256(
                &[
                    b"draupnir/equinox/struck".as_slice(),
                    &r.to_be_bytes(),
                    &s.to_be_bytes(),
                ]
                .concat(),
            )
        };
        let strikes = mine_house::draw::strikes(&seed(0), r, game.tempers());
        let m = strikes[0];
        seen[m as usize] += 1;
        let mut step = round::open_struck(game, r, &bets, &seed(0), &strikes).unwrap();
        let mut s = 1u32;
        loop {
            match step {
                Step::Done { outcome, returns } => {
                    // The house applies the multiple to the winning struck bet only.
                    let paid = round::strike_returns(
                        &bets,
                        &round::multiples(game, &bets, &strikes),
                        returns.clone(),
                    )
                    .unwrap();
                    assert_eq!(
                        Some(paid.clone()),
                        round::settle_struck(game, &bets, &outcome, &strikes).map(|x| x.returns)
                    );
                    assert_eq!(paid[1], returns[1], "the ladder's bet is never struck");
                    if returns[0] > 0 {
                        assert_eq!(paid[0], returns[0] * u128::from(m));
                        if m > 1 {
                            wins_struck += 1;
                        }
                    }
                    break;
                }
                Step::Open { shown, .. } => {
                    let d = replay(&bets, &shown).unwrap();
                    let choice = if d.ride_due {
                        FLIP
                    } else if shown.iter().filter(|b| **b >= TAKE_MARK).count() < 2 {
                        RIDE_DAY
                    } else {
                        TAKE
                    };
                    step = game
                        .act(
                            &bets,
                            0,
                            &shown,
                            choice,
                            &mut Draws::new(seed(s), r, s).with_strikes(&strikes),
                        )
                        .unwrap();
                    if let (RIDE_DAY, Step::Open { charges, .. }) = (choice, &step) {
                        for (c, l) in charges
                            .iter()
                            .zip(d.lamps.iter().filter(|l| l.fate == Fate::Reached))
                        {
                            let want = if l.struck {
                                struck_ride_edge(l.wins, m)
                            } else {
                                ride_edge(l.wins)
                            };
                            assert_eq!(Some(c.edge), want);
                            if l.struck && m > 1 {
                                struck_rides += 1;
                            }
                        }
                    }
                    s += 1;
                }
            }
        }
    }
    // One round in 12.5 struck, within four standard deviations; then x2 to x5 by weight.
    let struck = n - seen[1];
    let sd = (n as f64 * 0.08 * 0.92).sqrt();
    assert!(
        (struck as f64 - n as f64 * 0.08).abs() < 4.0 * sd,
        "{struck} of {n}"
    );
    assert!(
        seen[2] > seen[3] && seen[3] > seen[4] && seen[4] > seen[5] && seen[5] > 0,
        "{seen:?}"
    );
    assert!(
        struck_rides > 100 && wins_struck > 100,
        "{struck_rides} {wins_struck}"
    );
}

#[test]
fn the_replay_shows_a_struck_lamp_at_its_multiple() {
    let bets = [
        Bet {
            kind: STRUCK_DAY,
            amount: MINE,
        },
        Bet {
            kind: 1,
            amount: MINE,
        },
    ];
    // A first flip of DAY at x5: both reached; the struck one worth 5 x 1.71, next 5 x 3.35.
    let v = mine_house::view::equinox_struck(&bets, &[DAY], &[5]).unwrap();
    assert_eq!(v.get("strike"), Some(&mine_core::Json::Int(5)));
    let lamps = v.get("lamps").unwrap().as_arr().unwrap();
    let s =
        |l: &mine_core::Json, k: &str| l.get(k).and_then(mine_core::Json::as_str).map(String::from);
    assert_eq!(lamps[0].get("struck"), Some(&mine_core::Json::Bool(true)));
    assert_eq!(
        s(&lamps[0], "worth"),
        Some((5 * MINE * 171 / 100).to_string())
    );
    assert_eq!(
        s(&lamps[0], "next"),
        Some((5 * MINE * 335 / 100).to_string())
    );
    assert_eq!(s(&lamps[0], "rideEdge").as_deref(), Some("7/40"));
    assert_eq!(lamps[1].get("struck"), Some(&mine_core::Json::Bool(false)));
    assert_eq!(s(&lamps[1], "worth"), Some((MINE * 196 / 100).to_string()));
    assert_eq!(s(&lamps[1], "rideEdge").as_deref(), Some("1/25"));
    // Ridden on DAY and won, then taken: C is the acceptance's and both rides', the struck one's
    // at x5; the return is the chain's.
    let shown = [DAY, TAKE_MARK + RIDE_DAY, DAY, TAKE_MARK + TAKE, END];
    let v = mine_house::view::equinox_struck(&bets, &shown, &[5]).unwrap();
    let want_c = MINE * 253 / 10_000 + MINE / 50 + MINE * 7 / 40 + MINE / 25;
    assert_eq!(
        v.get("cost").and_then(mine_core::Json::as_str),
        Some(want_c.to_string().as_str())
    );
    let paid = round::settle_struck(games::game(EQUINOX).unwrap(), &bets, &shown, &[5]).unwrap();
    assert_eq!(paid.returns, vec![5 * MINE * 335 / 100, MINE * 384 / 100]);
    assert_eq!(
        v.get("returned").and_then(mine_core::Json::as_str),
        Some(paid.returned().to_string().as_str())
    );
    // With no strike it is the unstruck view.
    assert_eq!(
        mine_house::view::equinox_struck(&bets, &shown, &[]),
        mine_house::view::equinox(&bets, &shown)
    );
}
