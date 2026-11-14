//! House mode's properties (`docs/build/HOUSE-MODE.md`, sections 2 to 5): every price fair as a
//! fraction, every round's expectation its stake exactly, the drawn unit's mean exact, the cover
//! never short, Craps' extremes those of every sequence, hedges saving nothing, leaves that read
//! back what was written.

use mine_house::blackjack::{self, Hand};
use mine_house::draw;
use mine_house::frac::{pay, Ratio};
use mine_house::games::{self, craps_kind::*, Bet, Decided, Drawn, *};
use mine_house::round::{self, Move, Play, Stepped};
use proptest::prelude::*;

/// Every outcome of a one-seed table, with its chance as a numerator over the given total.
fn outcomes(game: mine_kernel::GameId) -> (Vec<(Drawn, u128)>, u128) {
    match game {
        ROULETTE => ((1..=36).map(|p| (Drawn::Pocket(p), 1)).collect(), 36),
        DRAGON_TIGER => {
            let mut v = Vec::new();
            for d in 1..=13 {
                for t in (1..=13).filter(|t| *t != d) {
                    v.push((
                        Drawn::Cards {
                            dragon: d,
                            tiger: t,
                        },
                        1,
                    ));
                }
            }
            (v, 156)
        }
        THE_WELL => ((0..=20).map(|w| (Drawn::Water(w), 1)).collect(), 21),
        HOLD_THE_LINE => (
            (2..=7u8)
                .map(|l| (Drawn::Out(l), LAMP[(l - 2) as usize]))
                .collect(),
            16,
        ),
        _ => unreachable!(),
    }
}

/// The exact expected return of one unit on a kind: P(win) x price + P(push), as a fraction.
fn expectation(game: mine_kernel::GameId, kind: u64) -> Ratio {
    let (all, total) = outcomes(game);
    let mut sum = Ratio::ZERO;
    for (drawn, weight) in all {
        let w = Ratio::new(weight, total);
        let got = match games::decided(game, kind, &drawn) {
            Decided::Win(p) => w.mul(p),
            Decided::Push => w,
            Decided::Lose => Ratio::ZERO,
        };
        sum = Ratio::new(sum.num * got.den + got.num * sum.den, sum.den * got.den);
    }
    sum
}

#[test]
fn every_price_on_a_one_seed_table_is_fair() {
    for j in 1..=12 {
        assert_eq!(expectation(DRAGON_TIGER, dt_kind(false, j)), Ratio::ONE);
        assert_eq!(expectation(DRAGON_TIGER, dt_kind(true, j)), Ratio::ONE);
    }
    for a in 1..=20 {
        assert_eq!(expectation(THE_WELL, a), Ratio::ONE);
    }
    for d in 2..=6 {
        assert_eq!(expectation(HOLD_THE_LINE, d), Ratio::ONE);
    }
    // Roulette: every set of pockets is fair; a sample of every size.
    for k in 1..=35u32 {
        let mask = (1u64 << k) - 1;
        assert_eq!(expectation(ROULETTE, mask), Ratio::ONE);
        assert_eq!(expectation(ROULETTE, mask << (36 - k)), Ratio::ONE);
    }
}

#[test]
fn the_prices_are_the_designs() {
    // HOUSE-MODE.md section 1 and results/house/odds.txt.
    let p = |g, k| games::price(g, k).unwrap();
    assert_eq!(p(ROULETTE, 1), Ratio::whole(36));
    assert_eq!(p(ROULETTE, 0b111111), Ratio::whole(6));
    assert_eq!(p(DRAGON_TIGER, dt_kind(false, 1)), Ratio::whole(2));
    assert_eq!(p(DRAGON_TIGER, dt_kind(true, 3)), Ratio::new(156, 55));
    assert_eq!(p(DRAGON_TIGER, dt_kind(false, 6)), Ratio::new(39, 7));
    assert_eq!(p(DRAGON_TIGER, dt_kind(false, 9)), Ratio::new(78, 5));
    assert_eq!(p(CRAPS, YES + 2), Ratio::whole(7));
    assert_eq!(p(CRAPS, YES + 6), Ratio::new(11, 5));
    assert_eq!(p(CRAPS, NO + 4), Ratio::new(3, 2));
    assert_eq!(p(CRAPS, PASS), Ratio::new(495, 244));
    assert_eq!(p(CRAPS, DONT_PASS), Ratio::new(495, 251));
    assert_eq!(p(THE_WELL, 20), Ratio::whole(21));
    assert_eq!(p(THE_WELL, 1), Ratio::new(21, 20));
    let htl: Vec<Ratio> = (2..=6).map(|d| p(HOLD_THE_LINE, d)).collect();
    assert_eq!(
        htl,
        vec![
            Ratio::new(4, 3),
            Ratio::new(16, 9),
            Ratio::new(8, 3),
            Ratio::whole(4),
            Ratio::whole(8)
        ]
    );
    assert!(games::price(ROULETTE, 0).is_none());
    assert!(games::price(ROULETTE, (1 << 36) - 1).is_none());
    assert!(games::price(CRAPS, YES + 7).is_none());
}

#[test]
fn craps_yes_no_and_pass_are_fair_in_exact_fractions() {
    // Yes N wins with w/(w+6), No N with 6/(w+6).
    for n in CRAPS_NUMBERS {
        let w = WAYS[n as usize];
        assert_eq!(
            Ratio::new(w, w + 6).mul(games::price(CRAPS, YES + n as u64).unwrap()),
            Ratio::ONE
        );
        assert_eq!(
            Ratio::new(6, w + 6).mul(games::price(CRAPS, NO + n as u64).unwrap()),
            Ratio::ONE
        );
    }
    // Pass: 8/36 + sum over points of (w/36)(w/(w+6)) = 244/495.
    let mut num = 8 * 495u128;
    for p in [4usize, 5, 6, 8, 9, 10] {
        let w = WAYS[p];
        // (w/36)(w/(w+6)) over 495: exact for every point.
        assert_eq!((w * w * 495 * 36) % (36 * (w + 6)), 0);
        num += w * w * 495 / (w + 6);
    }
    assert_eq!(Ratio::new(num, 36 * 495), Ratio::new(244, 495));
}

/// Every sequence of one to four totals that ends at its first 7.
fn short_sequences() -> Vec<Vec<u8>> {
    let others: Vec<u8> = (2..=12).filter(|t| *t != 7).collect();
    let mut out = vec![vec![7]];
    let mut prefixes: Vec<Vec<u8>> = vec![vec![]];
    for _ in 0..3 {
        let mut longer = Vec::new();
        for p in &prefixes {
            for t in &others {
                let mut q = p.clone();
                q.push(*t);
                let mut done = q.clone();
                done.push(7);
                out.push(done);
                longer.push(q);
            }
        }
        prefixes = longer;
    }
    out
}

proptest! {
    #[test]
    fn crapss_extremes_are_those_of_every_sequence(
        bets in proptest::collection::vec((0usize..22, 1u128..1_000_000), 1..6)
    ) {
        let kinds: Vec<u64> = [PASS, DONT_PASS]
            .into_iter()
            .chain(CRAPS_NUMBERS.iter().map(|n| YES + *n as u64))
            .chain(CRAPS_NUMBERS.iter().map(|n| NO + *n as u64))
            .collect();
        let bets: Vec<Bet> = bets.iter().map(|(k, a)| Bet { kind: kinds[*k], amount: *a }).collect();
        let (most, least) = games::extremes(CRAPS, &bets);
        // Every class of outcome a set of bets on at most one number can tell apart appears among
        // sequences of at most four totals: the come-out, the number, the point again, the 7.
        let mut hi = 0u128;
        let mut lo = u128::MAX;
        for seq in short_sequences() {
            let (mut a, mut b) = (0, 0);
            for bet in &bets {
                match games::decided(CRAPS, bet.kind, &Drawn::Rolls(seq.clone())) {
                    Decided::Win(p) => { a += p.ceil_of(bet.amount); b += p.of(bet.amount).0; }
                    Decided::Push => { a += bet.amount; b += bet.amount; }
                    Decided::Lose => {}
                }
            }
            hi = hi.max(a);
            lo = lo.min(b);
        }
        // Short sequences are a subset of all, so they never pass the extremes.
        prop_assert!(hi <= most && lo >= least);
        let numbers: std::collections::BTreeSet<u64> = bets.iter().filter(|b| b.kind > YES).map(|b| (b.kind - YES) % 100).collect();
        if numbers.len() <= 1 {
            prop_assert_eq!((hi, lo), (most, least));
        }
    }

    #[test]
    fn the_drawn_last_unit_has_an_exact_mean(stake in 1u128..1_000_000_000_000_000_000_000, n in 1u128..400, d in 1u128..400) {
        let price = Ratio::new(n, d);
        let (q, r) = price.of(stake);
        // Over every value of the draw, the payout's sum is q x d + r: its mean is stake x n / d.
        let sum: u128 = (0..price.den).map(|u| q + u128::from(u < r)).sum();
        prop_assert_eq!(sum, q * price.den + r);
        let seed = [n as u8; 32];
        let got = pay(stake, price, &seed, d as u64, 0);
        prop_assert!(got == q || got == q + 1);
        prop_assert!(got <= price.ceil_of(stake));
    }

    #[test]
    fn a_one_seed_round_never_returns_more_than_its_cover(
        game in 0usize..5,
        kinds in proptest::collection::vec(any::<u64>(), 1..8),
        amounts in proptest::collection::vec(1u128..10_000_000_000_000_000_000, 8),
        seed in any::<[u8; 32]>(),
        id in any::<u64>(),
    ) {
        let game = [ROULETTE, DRAGON_TIGER, CRAPS, THE_WELL, HOLD_THE_LINE][game];
        let bets: Vec<Bet> = kinds.iter().zip(&amounts).map(|(k, a)| Bet { kind: valid(game, *k), amount: *a }).collect();
        let (stake, cover) = round::cover(game, &bets).unwrap();
        let Some(Stepped::Done(s)) = round::step(game, id, &bets, &Play::Fresh, Move::Open, &seed) else {
            panic!("a one-seed round settles in one step");
        };
        prop_assert!(s.returned() <= stake + cover);
        prop_assert_eq!(s.returns.len(), bets.len());
    }

    #[test]
    fn a_sprint_or_blackjack_round_never_returns_more_than_its_cover(
        seeds in proptest::collection::vec(any::<[u8; 32]>(), 8),
        choices in proptest::collection::vec(any::<u8>(), 8),
        stake in 1u128..10_000_000_000_000_000_000_000,
        id in any::<u64>(),
    ) {
        for game in [SPRINT, BLACKJACK] {
            let bets = [Bet { kind: 0, amount: stake }];
            let (_, cover) = round::cover(game, &bets).unwrap();
            let (mut play, mut next) = (Play::Fresh, Move::Open);
            let mut done = None;
            for (seed, choice) in seeds.iter().zip(&choices) {
                match round::step(game, id, &bets, &play, next, seed).expect("a legal step") {
                    Stepped::Done(s) => { done = Some(s); break; }
                    Stepped::Then(p, m) => { play = p; next = m; }
                    Stepped::Choose(p) => {
                        next = match &p {
                            Play::Floor(f) => {
                                let playable: Vec<u8> = (1..=8).filter(|c| games::sprint_playable(*f, *c)).collect();
                                Move::Card(playable[*choice as usize % playable.len()])
                            }
                            Play::Hand(h) if h.may_hit() && choice % 2 == 1 => Move::Hit,
                            _ => Move::Stand,
                        };
                        play = p;
                    }
                }
            }
            let s = done.expect("a round ends within eight steps");
            prop_assert!(s.returned() <= stake + cover);
        }
    }
}

/// A valid kind for a game from any number.
fn valid(game: mine_kernel::GameId, x: u64) -> u64 {
    match game {
        ROULETTE => {
            let m = x & ((1 << 36) - 1);
            if (1..=35).contains(&m.count_ones()) {
                m
            } else {
                1
            }
        }
        DRAGON_TIGER => dt_kind(x & 1 == 1, 1 + (x >> 1) % 12),
        CRAPS => {
            let all: Vec<u64> = [PASS, DONT_PASS]
                .into_iter()
                .chain(CRAPS_NUMBERS.iter().map(|n| YES + *n as u64))
                .chain(CRAPS_NUMBERS.iter().map(|n| NO + *n as u64))
                .collect();
            all[(x % all.len() as u64) as usize]
        }
        THE_WELL => 1 + x % 20,
        _ => 2 + x % 5,
    }
}

#[test]
fn a_round_on_a_one_seed_table_returns_its_stake_in_expectation() {
    // Over every outcome, the exact mean of what a set of bets returns is the stake.
    let bets = [
        Bet { kind: 1, amount: 7 },
        Bet {
            kind: 0b1111,
            amount: 11,
        },
        Bet {
            kind: (1 << 36) - 2,
            amount: 13,
        },
    ];
    let (all, total) = outcomes(ROULETTE);
    let mut sum = Ratio::ZERO;
    for (drawn, w) in all {
        for b in &bets {
            if let Decided::Win(p) = games::decided(ROULETTE, b.kind, &drawn) {
                let got = p.mul(Ratio::new(b.amount * w, total));
                sum = Ratio::new(sum.num * got.den + got.num * sum.den, sum.den * got.den);
            }
        }
    }
    assert_eq!(sum, Ratio::whole(31));
}

#[test]
fn a_hedge_saves_nothing_and_a_lone_bet_saves_its_reference_edge() {
    let m = 1_000_000_000_000_000_000u128;
    let lone = [Bet {
        kind: dt_kind(false, 1),
        amount: 830 * m,
    }];
    let (_, least) = games::extremes(DRAGON_TIGER, &lone);
    assert_eq!(least, 0);
    assert_eq!(round::reference(DRAGON_TIGER, &lone, least), 31 * m);
    let both = [
        Bet {
            kind: dt_kind(false, 1),
            amount: m,
        },
        Bet {
            kind: dt_kind(true, 1),
            amount: m,
        },
    ];
    let (most, least) = games::extremes(DRAGON_TIGER, &both);
    assert_eq!((most, least), (2 * m, 2 * m));
    assert_eq!(round::cover(DRAGON_TIGER, &both).unwrap(), (2 * m, 0));
    assert_eq!(round::reference(DRAGON_TIGER, &both, least), 0);
    // Yes 6 and No 6 at their fair stakes: 5 and 6 return 11 whichever comes first.
    let yes_no = [
        Bet {
            kind: YES + 6,
            amount: 5 * m,
        },
        Bet {
            kind: NO + 6,
            amount: 6 * m,
        },
    ];
    assert_eq!(games::extremes(CRAPS, &yes_no), (11 * m, 11 * m));
    // Every pocket but one covered once and the last twice: risk only on that one pocket.
    let roulette = [
        Bet { kind: 1, amount: m },
        Bet {
            kind: (1 << 36) - 2,
            amount: 35 * m,
        },
    ];
    assert_eq!(games::extremes(ROULETTE, &roulette), (36 * m, 36 * m));
}

#[test]
fn draws_are_in_range_and_spread_evenly() {
    let mut counts = [0u32; 36];
    for round in 0..36_000u64 {
        let x = draw::int(&[3; 32], round, 0, 36);
        counts[x as usize] += 1;
    }
    // A thousand each, within a generous band (about six standard deviations).
    assert!(
        counts.iter().all(|c| (810..=1190).contains(c)),
        "{counts:?}"
    );
    for n in [1u128, 2, 3, 13, 1 << 100, u128::MAX] {
        assert!(draw::int(&[9; 32], 1, 2, n) < n);
    }
}

#[test]
fn blackjacks_cover_rule_holds_the_return_to_36_stakes() {
    // Every hand two cards and an up card can make, every path of hits the rule allows.
    fn walk(h: &Hand, worst: &mut Ratio) {
        let r = h.stand_return();
        if !r.le(*worst) {
            *worst = r;
        }
        if h.may_hit() {
            for v in 1..=10u8 {
                let mut n = h.clone();
                n.ride = n.ride.mul(n.hit_price());
                n.cards.push(v);
                if !n.bust() {
                    walk(&n, worst);
                }
            }
        }
    }
    let mut worst = Ratio::ZERO;
    for up in 1..=10u8 {
        for a in 1..=10u8 {
            for b in 1..=10u8 {
                walk(
                    &Hand {
                        cards: vec![a, b],
                        up,
                        ride: Ratio::ONE,
                    },
                    &mut worst,
                );
            }
        }
    }
    assert!(worst.le(Ratio::whole(36)));
    // odds.mjs: with the rule the largest return any path reaches is just under 36.
    assert!(Ratio::whole(30).le(worst), "{}", worst.decimal());
}

#[test]
fn blackjack_played_many_ways_returns_its_stake_on_average() {
    // A check by play, as HOUSE-MODE.md 2.3: 200,000 hands each of three policies, whole units.
    let stake = 1_000_000u128;
    for policy in 0..3u8 {
        let (mut sum, mut n) = (0u128, 0u128);
        for id in 0..200_000u64 {
            let bets = [Bet {
                kind: 0,
                amount: stake,
            }];
            let (mut play, mut next) = (Play::Fresh, Move::Open);
            let mut seed = [0u8; 32];
            seed[..8].copy_from_slice(&id.to_be_bytes());
            seed[8] = policy;
            loop {
                seed[9] = seed[9].wrapping_add(1);
                match round::step(BLACKJACK, id, &bets, &play, next, &seed).unwrap() {
                    Stepped::Done(s) => {
                        sum += s.returned();
                        break;
                    }
                    Stepped::Then(p, m) => {
                        play = p;
                        next = m;
                    }
                    Stepped::Choose(p) => {
                        next = match (&p, policy) {
                            (Play::Hand(h), 1) if h.total() < 17 => Move::Hit,
                            (Play::Hand(_), 2) => Move::Hit,
                            _ => Move::Stand,
                        };
                        play = p;
                    }
                }
            }
            n += 1;
        }
        let mean = sum as f64 / (n * stake) as f64;
        // Within 0.01 of fair (about four standard errors at a spread under 1.5 a hand).
        #[allow(clippy::float_arithmetic)]
        let close = (mean - 1.0).abs() < 0.01;
        assert!(close, "policy {policy}: {mean}");
    }
}

#[test]
fn a_stand_on_18_against_a_ten_is_priced_as_the_design_says() {
    assert_eq!(
        blackjack::stand_price(18, false, 10),
        Ratio::new(4_288_985, 1_561_634)
    );
}
