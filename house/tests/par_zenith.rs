//! Zenith's par sheet (`docs/build/par/zenith.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 105, each is proved by enumerating every run of six
//! ranks of a fresh 8-deck shoe through the chain's game (`Game::settle` on the run's twelve
//! bytes), and the seed's hands have the sheet's chances and draw only the cards the rule calls.
//! The sky bets (MECHANICS 3.6) have their own table and proof: their C, their chances, the
//! tuning row's figures, the sky the page reads (`zenith::sky`), and a worst case whose classes
//! are every class the enumeration reaches.

use mine_core::keccak256;
use mine_edge_rules::baccarat::{self, Card};
use mine_house::draw::Draws;
use mine_house::games::{self, bc, zenith, Bet, BACCARAT};
use mine_house::round;
use mine_house::view;
use mine_kernel::MINE;
use num_bigint::BigInt;
use num_rational::BigRational;
use std::collections::BTreeSet;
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
    kind: u64,
    wager: String,
    pays: String,
    win: (u128, u128),
    push: (u128, u128),
    c: (u128, u128),
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/zenith.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/zenith.md");
    let body = text
        .split("<!-- par:zenith:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:zenith:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("baccarat."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                kind: c[2].parse().unwrap(),
                wager: c[3].to_string(),
                pays: c[4].to_string(),
                win: frac(c[5]),
                push: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

/// Every ordered run of six ranks of a fresh shoe with its weight, as twelve outcome bytes of
/// the hand it deals (suits all spades: no bet here reads a suit).
fn each_run(mut f: impl FnMut(&[u8], u128)) -> u128 {
    fn walk(
        k: usize,
        w: u128,
        left: &mut [u128; 13],
        ranks: &mut [u8; 6],
        total: &mut u128,
        f: &mut dyn FnMut(&[u8], u128),
    ) {
        if k == 6 {
            let h = baccarat::deal(&mut ranks.iter().map(|&rank| Card { rank, suit: 0 })).unwrap();
            f(&zenith::outcome_of(&h), w);
            *total += w;
            return;
        }
        for r in 0..13 {
            let n = left[r];
            left[r] -= 1;
            ranks[k] = r as u8 + 1;
            walk(k + 1, w * n, left, ranks, total, f);
            left[r] += 1;
        }
    }
    let mut total = 0;
    walk(0, 1, &mut [32; 13], &mut [0; 6], &mut total, &mut f);
    total
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 5);
    let game = games::game(BACCARAT).unwrap();
    let cat = game.catalogue();
    // The five above and the two sky bets.
    assert_eq!(cat.len(), 7);
    // A stake of 20 units makes Banker's 19:20 whole.
    let book: Vec<Bet> = cat
        .iter()
        .map(|e| Bet {
            kind: e.kind,
            amount: 20,
        })
        .collect();
    let mut back = vec![0u128; book.len()];
    let mut win = vec![0u128; book.len()];
    let mut push = vec![0u128; book.len()];
    let total = each_run(|outcome, w| {
        let r = game
            .settle(&book, outcome)
            .expect("every dealt hand settles");
        for i in 0..book.len() {
            back[i] += w * r[i];
            win[i] += w * u128::from(r[i] > 20);
            push[i] += w * u128::from(r[i] == 20);
        }
    });
    assert_eq!(total, 4_998_398_275_503_360);
    for row in &rows {
        let i = cat
            .iter()
            .position(|e| e.kind == row.kind)
            .expect("the row's bet");
        let e = &cat[i];
        assert_eq!(e.wager, row.wager);
        let pays = match e.ratio {
            Some((n, d)) => format!("{n}:{d}"),
            None => format!("{}:1", e.pays),
        };
        assert_eq!(pays, row.pays, "{}", e.label);
        assert_eq!(
            (e.edge.num, e.edge.den),
            reduced(row.c.0, row.c.1),
            "{}",
            e.label
        );
        assert_eq!(baccarat::law(e.wager).unwrap().edge, e.edge);
        assert_eq!(
            reduced(win[i], total),
            reduced(row.win.0, row.win.1),
            "{}: wins",
            e.label
        );
        assert_eq!(
            reduced(push[i], total),
            reduced(row.push.0, row.push.1),
            "{}: pushes",
            e.label
        );
        let cases = 20 * total;
        assert_eq!(
            reduced(cases - back[i], cases),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
    }
}

#[test]
fn an_outcome_names_only_a_hand_the_rule_deals() {
    let game = games::game(BACCARAT).unwrap();
    let one = [Bet {
        kind: bc::PLAYER,
        amount: MINE,
    }];
    // Every class of the worst case is a hand the rule deals.
    for o in game.outcomes() {
        assert!(game.settle(&one, &o).is_some());
    }
    // P 2 + 1 = 3 draws a 5 (8); B 4 + 2 = 6 draws against a 5? No: 6 stands against a 5.
    let ok = [2, 0, 1, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&ok).is_some());
    // The same with a third card for Banker that the rule never calls.
    let extra = [2, 0, 1, 0, 5, 0, 4, 1, 2, 1, 9, 1];
    assert!(zenith::hand_of(&extra).is_none());
    // Player standing on 7 with a third card.
    let stood = [4, 0, 3, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&stood).is_none());
    // A natural that drew.
    let natural = [4, 0, 4, 0, 5, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&natural).is_none());
    // Missing a third card the rule calls: P 3, B 6.
    let short = [2, 0, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0];
    assert!(zenith::hand_of(&short).is_none());
    // Bad ranks, suits and lengths.
    assert!(zenith::hand_of(&[14, 0, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0]).is_none());
    assert!(zenith::hand_of(&[1, 4, 1, 0, 0, 0, 4, 1, 2, 1, 0, 0]).is_none());
    assert!(zenith::hand_of(&ok[..11]).is_none());
    // Every hand the enumeration deals reads back as itself.
    let mut n = 0u64;
    each_run(|o, _| {
        n += 1;
        if n.is_multiple_of(97) {
            let h = zenith::hand_of(o).expect("a dealt hand");
            assert_eq!(zenith::outcome_of(&h), o);
        }
    });
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_sides() {
    let book = [
        Bet {
            kind: bc::BANKER,
            amount: 5 * MINE,
        },
        Bet {
            kind: bc::TIE,
            amount: MINE,
        },
        Bet {
            kind: bc::PLAYER_TWIN,
            amount: MINE,
        },
    ];
    let q = round::quote(BACCARAT, &book).unwrap();
    // C to the unit: each charge's exact part summed, rounded down once.
    let e = |k: u64| {
        games::catalogue(BACCARAT)
            .into_iter()
            .find(|e| e.kind == k)
            .unwrap()
            .edge
    };
    let (b, t, p) = (e(bc::BANKER), e(bc::TIE), e(bc::PLAYER_TWIN));
    // Least common denominator of the three.
    let lcm = |a: u128, b: u128| a / gcd(a, b) * b;
    let den = lcm(lcm(b.den, t.den), p.den);
    let exact_num = |a: u128, f: mine_edge_rules::law::Frac| {
        // amount × f exactly as (q, r) over f.den.
        let q = a / f.den * f.num;
        let r = a % f.den * f.num;
        (q + r / f.den, r % f.den * (den / f.den))
    };
    let (q1, r1) = exact_num(5 * MINE, b);
    let (q2, r2) = exact_num(MINE, t);
    let (q3, r3) = exact_num(MINE, p);
    assert_eq!(q.cost, q1 + q2 + q3 + (r1 + r2 + r3) / den);
    // The worst for the house: a tie with Player's twins (TIE 8, TWIN 11, BANKER pushes).
    assert_eq!(q.max_profit, 8 * MINE + 11 * MINE);
    // PLAYER and BANKER together never both win: the worst is Player's win, 1 less 1.
    let both = [
        Bet {
            kind: bc::PLAYER,
            amount: MINE,
        },
        Bet {
            kind: bc::BANKER,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(BACCARAT, &both).unwrap().max_profit, 0);
    // Banker's 19:20 on a 0.01 MINE quantum is whole: 0.13 MINE returns 0.2535.
    let banker_win = game_settle(
        &[Bet {
            kind: bc::BANKER,
            amount: 13 * MINE / 100,
        }],
        &[13, 0, 13, 1, 0, 0, 9, 0, 10, 1, 0, 0],
    );
    assert_eq!(banker_win, vec![2535 * MINE / 10_000]);
}

fn game_settle(bets: &[Bet], outcome: &[u8]) -> Vec<u128> {
    games::game(BACCARAT)
        .unwrap()
        .settle(bets, outcome)
        .unwrap()
}

#[test]
fn hands_from_the_seed_have_the_sheets_chances_and_draw_only_what_the_rule_calls() {
    let n = 100_000u64;
    let (mut winners, mut twins, mut thirds) = ([0u64; 3], [0u64; 2], 0u64);
    for i in 0..n {
        let s = keccak256(&[b"draupnir/zenith/par".as_slice(), &i.to_be_bytes()].concat());
        let mut d = Draws::new(s, i, 0);
        let o = games::game(BACCARAT).unwrap().draw(&mut d);
        let h = zenith::hand_of(&o).expect("the draw deals a hand the rule names");
        // The same seed's first cards, drawn one by one, are the hand's in the rule's order.
        let mut again = Draws::new(s, i, 0);
        let mut shown = Vec::new();
        let order: Vec<Card> = [h.player[0], h.banker[0], h.player[1], h.banker[1]]
            .into_iter()
            .chain(h.player.get(2).copied())
            .chain(h.banker.get(2).copied())
            .collect();
        for c in &order {
            assert_eq!(again.card(8, &mut shown), *c);
        }
        thirds += (order.len() - 4) as u64;
        winners[match h.winner {
            baccarat::Winner::Player => 0,
            baccarat::Winner::Banker => 1,
            baccarat::Winner::Tie => 2,
        }] += 1;
        twins[0] += u64::from(h.player[0].rank == h.player[1].rank);
        twins[1] += u64::from(h.banker[0].rank == h.banker[1].rank);
    }
    let ex = [
        0.446_246_609_343_596_83,
        0.458_597_422_632_763,
        0.095_155_968_023_640_2,
    ];
    let x: f64 = winners
        .iter()
        .zip(ex)
        .map(|(o, p)| {
            let e = p * n as f64;
            (*o as f64 - e).powi(2) / e
        })
        .sum();
    // Two degrees of freedom: the 0.1% critical value is 13.82.
    assert!(x < 13.82, "winners chi-square {x}: {winners:?}");
    for t in twins {
        let p = 31.0 / 415.0;
        let z = (t as f64 - p * n as f64) / (p * (1.0 - p) * n as f64).sqrt();
        assert!(z.abs() < 3.3, "twins z {z}");
    }
    // Some hands draw a third card and some do not.
    assert!(thirds > n / 2 && thirds < 2 * n);
}

/// A row of the sky table: kind, par row, pays, chance of a win, C.
type SkyRow = (u64, String, String, (u128, u128), (u128, u128));

/// The sky table's rows.
fn sky_sheet() -> Vec<SkyRow> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/zenith.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/zenith.md");
    let body = text
        .split("<!-- par:zenith-sky:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:zenith-sky:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("zenith."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            (
                c[2].parse().unwrap(),
                c[3].to_string(),
                c[4].to_string(),
                frac(c[5]),
                frac(c[6]),
            )
        })
        .collect()
}

/// A side's running total of values, without the modulo: the card (0, 1, 2) at which it first
/// reaches ten, worked out here apart from the module.
fn passes(cards: &[Card]) -> Option<u8> {
    let mut run = 0u8;
    for (i, c) in cards.iter().enumerate() {
        run += if c.rank >= 10 { 0 } else { c.rank };
        if run >= 10 {
            return Some(i as u8);
        }
    }
    None
}

fn seven() -> Vec<Bet> {
    // A stake of 100 units makes Banker's 19:20 and the sky's 21:25 and 23:5 whole.
    games::catalogue(BACCARAT)
        .iter()
        .map(|e| Bet {
            kind: e.kind,
            amount: 100,
        })
        .collect()
}

#[test]
fn the_sky_bets_are_the_sheets_and_their_enumeration() {
    let rows = sky_sheet();
    assert_eq!(rows.len(), 2);
    let game = games::game(BACCARAT).unwrap();
    let cat = game.catalogue();
    let book = seven();
    let at = |k: u64| book.iter().position(|b| b.kind == k).unwrap();
    let (ot, ze, banker) = (at(bc::OVER_THE_TOP), at(bc::ZENITH), at(bc::BANKER));
    let (mut back, mut win) = ([0u128; 2], [0u128; 2]);
    let (mut third_only, mut nine) = (0u128, [0u128; 2]);
    let (mut often_hit, mut often_glow) = (0u128, 0u128);
    let mut classes = BTreeSet::new();
    let total = each_run(|outcome, w| {
        let r = game
            .settle(&book, outcome)
            .expect("every dealt hand settles");
        let h = zenith::hand_of(outcome).unwrap();
        let sky = zenith::sky(&h);
        // The sky the page reads is the module's settlement, and worked out apart.
        assert_eq!(sky.player, passes(&h.player));
        assert_eq!(sky.banker, passes(&h.banker));
        assert_eq!(r[ot] > 0, sky.over());
        assert_eq!(r[ze] > 0, sky.zenith);
        let natural_nine = |c: &[Card]| baccarat::score(&c[..2]) == 9;
        assert_eq!(
            sky.zenith,
            match h.winner {
                baccarat::Winner::Player => natural_nine(&h.player),
                baccarat::Winner::Banker => natural_nine(&h.banker),
                baccarat::Winner::Tie => false,
            }
        );
        for (j, i) in [ot, ze].into_iter().enumerate() {
            back[j] += w * r[i];
            win[j] += w * u128::from(r[i] > 100);
        }
        if sky.over() && sky.player.is_none_or(|i| i == 2) && sky.banker.is_none_or(|i| i == 2) {
            third_only += w;
        }
        if sky.zenith {
            nine[usize::from(h.winner == baccarat::Winner::Banker)] += w;
        }
        // OFTEN: BANKER with OVER THE TOP at halves, 50 units each.
        let often = r[banker] / 2 + r[ot] / 2;
        often_hit += w * u128::from(often > 0);
        often_glow += w * u128::from(often > 0 && often < 100);
        classes.insert(r);
    });
    for (j, (kind, wager, pays, p, c)) in rows.iter().enumerate() {
        let e = cat.iter().find(|e| e.kind == *kind).expect("the row's bet");
        assert_eq!(e.wager, wager);
        let (n, d) = e.ratio.expect("a sky bet's payout is a ratio");
        assert_eq!(&format!("{n}:{d}"), pays);
        assert_eq!(e.pays, n.div_ceil(d));
        assert!(e.pays < mine_kernel::house::TOP_RETURN, "the 1,000x cap");
        assert!(!e.half_on_tie && !e.removable);
        assert_eq!((e.edge.num, e.edge.den), reduced(c.0, c.1), "{}", e.label);
        let law = zenith::law(wager).expect("its law");
        assert_eq!(law.edge, e.edge);
        assert_eq!(
            reduced(win[j], total),
            reduced(p.0, p.1),
            "{}: wins",
            e.label
        );
        // Its law: a win at n/d with the row's chance, a loss otherwise.
        assert_eq!(law.outcomes.len(), 2);
        let (lose, won) = (law.outcomes[0], law.outcomes[1]);
        assert_eq!((lose.1.num, lose.1.den), (-1, 1));
        assert_eq!((won.1.num, won.1.den), (n as i128, d));
        assert_eq!((won.0.num, won.0.den), reduced(p.0, p.1));
        assert_eq!((lose.0.num, lose.0.den), reduced(p.1 - p.0, p.1));
        let cases = 100 * total;
        assert_eq!(
            reduced(cases - back[j], cases),
            reduced(c.0, c.1),
            "{}: C by enumeration",
            e.label
        );
        // And in closed form: 1 - (1 + n/d) x P(win).
        assert_eq!(reduced(d * p.1 - (n + d) * p.0, d * p.1), reduced(c.0, c.1));
        assert!(c.0 * 20 < c.1, "under 5% of its stake");
    }
    assert_eq!(reduced(third_only, total), (2225190224, 33376056861));
    assert_eq!(reduced(nine[0], total), (7926784, 92244789));
    assert_eq!(reduced(nine[1], total), (7926784, 92244789));
    // The tuning row (MECHANICS 5): OFTEN hits 79.03%, and a Glow on 49.85% of rounds.
    assert_eq!(reduced(often_hit, total), (15431465834741, 19524993263685));
    assert_eq!(reduced(often_glow, total), (83185352344, 166880284305));
    // The worst case is honest: the classes `Game::outcomes` names are every class of return
    // vector the enumeration reaches, no more and no fewer.
    let named: BTreeSet<Vec<u128>> = game
        .outcomes()
        .iter()
        .map(|o| game.settle(&book, o).expect("a dealt hand"))
        .collect();
    assert_eq!(classes.len(), 32);
    assert_eq!(named, classes);
    assert_eq!(game.outcomes().len(), 32);
}

#[test]
fn the_classes_before_the_sky_are_the_twelve_they_were() {
    // The five bets' worst cases are unchanged: the first twelve classes are the old twelve.
    const OLD: [[u8; 4]; 12] = [
        [9, 2, 10, 3],
        [4, 2, 4, 3],
        [9, 2, 10, 2],
        [4, 2, 4, 2],
        [2, 9, 3, 10],
        [2, 4, 3, 4],
        [2, 9, 2, 10],
        [2, 4, 2, 4],
        [4, 3, 3, 4],
        [9, 3, 9, 5],
        [3, 9, 5, 9],
        [4, 9, 4, 9],
    ];
    let outcomes = games::game(BACCARAT).unwrap().outcomes();
    for (o, r) in outcomes.iter().zip(OLD) {
        let mut it = r.iter().enumerate().map(|(i, &rank)| Card {
            rank,
            suit: (i % 2) as u8,
        });
        assert_eq!(*o, zenith::outcome_of(&baccarat::deal(&mut it).unwrap()));
    }
}

#[test]
fn a_book_with_sky_bets_reserves_its_worst_and_earns_its_c() {
    let e = |k: u64| {
        games::catalogue(BACCARAT)
            .into_iter()
            .find(|e| e.kind == k)
            .unwrap()
    };
    let one = |kind| Bet { kind, amount: MINE };
    // One bet alone: its best win.
    let q = round::quote(BACCARAT, &[one(bc::OVER_THE_TOP)]).unwrap();
    assert_eq!(q.max_profit, MINE * 21 / 25);
    assert_eq!(q.cost, MINE * 1116933941 / 40424416695);
    assert!(!q.long);
    let q = round::quote(BACCARAT, &[one(bc::ZENITH)]).unwrap();
    assert_eq!(q.max_profit, MINE * 23 / 5);
    assert_eq!(q.cost, MINE * 2474863 / 65889135);
    // TIE, OVER THE TOP and ZENITH: a tie over the top (8 + 0.84 - 1) beats a zenith over the top
    // (4.6 + 0.84 - 1): ZENITH never wins on a tie.
    let q = round::quote(
        BACCARAT,
        &[one(bc::TIE), one(bc::OVER_THE_TOP), one(bc::ZENITH)],
    )
    .unwrap();
    assert_eq!(q.max_profit, 8 * MINE + MINE * 21 / 25 - MINE);
    // ZENITH, PLAYER TWIN and OVER THE TOP: a natural nine is never its own twin, so Player's
    // zenith cannot be Player's twin; Banker's zenith with Player's twins over the top can.
    let q = round::quote(
        BACCARAT,
        &[one(bc::ZENITH), one(bc::PLAYER_TWIN), one(bc::OVER_THE_TOP)],
    )
    .unwrap();
    assert_eq!(q.max_profit, MINE * 23 / 5 + 11 * MINE + MINE * 21 / 25);
    // Every book of the seven bets, each in or out, at a stake of 1, 3 and 7 MINE by kind:
    // the quote's worst is the most over the enumeration's 32 classes, brute force.
    let game = games::game(BACCARAT).unwrap();
    let kinds: Vec<u64> = games::catalogue(BACCARAT).iter().map(|e| e.kind).collect();
    for mask in 1u32..(1 << kinds.len()) {
        let book: Vec<Bet> = kinds
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(i, &kind)| Bet {
                kind,
                amount: [1, 3, 7][i % 3] * MINE,
            })
            .collect();
        let stake: u128 = book.iter().map(|b| b.amount).sum();
        let most = game
            .outcomes()
            .iter()
            .map(|o| game.settle(&book, o).unwrap().iter().sum::<u128>())
            .max()
            .unwrap();
        let q = round::quote(BACCARAT, &book).unwrap();
        assert_eq!(q.max_profit, most.saturating_sub(stake), "{mask:b}");
        // Its C is each bet's C at its catalogue edge, summed exactly.
        let exact: BigRational = book
            .iter()
            .map(|b| {
                let f = e(b.kind).edge;
                BigRational::new(BigInt::from(b.amount * f.num), BigInt::from(f.den))
            })
            .sum();
        assert_eq!(BigInt::from(q.cost), exact.floor().to_integer(), "{mask:b}");
    }
    // A sky win on a 0.01 MINE quantum is whole: 0.13 MINE over the top returns 0.2392.
    let over = game
        .settle(
            &[Bet {
                kind: bc::OVER_THE_TOP,
                amount: 13 * MINE / 100,
            }],
            // Player 7, 9 (6) passes on its second card and stands; Banker 2, 4 (6) stands.
            &[7, 0, 9, 0, 0, 0, 2, 1, 4, 1, 0, 0],
        )
        .unwrap();
    assert_eq!(over, vec![2392 * MINE / 10_000]);
    // Unknown kinds are still refused.
    assert!(game
        .settle(
            &[Bet {
                kind: 8,
                amount: MINE
            }],
            &game.outcomes()[0]
        )
        .is_none());
}

#[test]
fn the_catalogue_carries_the_sky_bets_with_their_laws() {
    let cat = view::catalogue(BACCARAT);
    let bets = cat.get("bets").and_then(|b| b.as_arr()).unwrap();
    assert_eq!(bets.len(), 7);
    assert!(cat.get("lightning").is_none(), "no tempers at Zenith");
    let row = |k: i64| {
        bets.iter()
            .find(|b| b.get("kind").and_then(|x| x.as_int()) == Some(k))
            .unwrap()
    };
    for (kind, label, mnemonic, pays, ppu, p, net) in [
        (
            6,
            "Over the Top",
            "ot",
            "21 to 25",
            1,
            "98268706885/185952316797",
            "21/25",
        ),
        (7, "Zenith", "z", "23 to 5", 5, "15853568/92244789", "23/5"),
    ] {
        let r = row(kind);
        assert_eq!(r.get("label").and_then(|x| x.as_str()), Some(label));
        assert_eq!(r.get("mnemonic").and_then(|x| x.as_str()), Some(mnemonic));
        assert_eq!(r.get("pays").and_then(|x| x.as_str()), Some(pays));
        assert_eq!(r.get("profitPerUnit").and_then(|x| x.as_int()), Some(ppu));
        let law = r.get("law").and_then(|x| x.as_arr()).expect("a law");
        assert_eq!(law.len(), 2);
        assert_eq!(law[1].get("p").and_then(|x| x.as_str()), Some(p));
        assert_eq!(law[1].get("net").and_then(|x| x.as_str()), Some(net));
    }
    // The five keep their rows.
    for (kind, pays) in [
        (1, "1 to 1"),
        (2, "19 to 20"),
        (3, "8 to 1"),
        (4, "11 to 1"),
        (5, "11 to 1"),
    ] {
        assert_eq!(row(kind).get("pays").and_then(|x| x.as_str()), Some(pays));
    }
}

#[test]
fn hands_from_the_seed_go_over_the_top_and_reach_zenith_at_the_sheets_chances() {
    let n = 40_000u64;
    let (mut over, mut zen) = (0u64, 0u64);
    let game = games::game(BACCARAT).unwrap();
    for i in 0..n {
        let s = keccak256(&[b"draupnir/zenith/sky".as_slice(), &i.to_be_bytes()].concat());
        let o = game.draw(&mut Draws::new(s, i, 0));
        let sky = zenith::sky(&zenith::hand_of(&o).unwrap());
        over += u64::from(sky.over());
        zen += u64::from(sky.zenith);
    }
    for (got, p) in [
        (over, 98268706885.0 / 185952316797.0),
        (zen, 15853568.0 / 92244789.0),
    ] {
        let z = (got as f64 - p * n as f64) / (p * (1.0 - p) * n as f64).sqrt();
        assert!(z.abs() < 3.3, "z {z}");
    }
}
