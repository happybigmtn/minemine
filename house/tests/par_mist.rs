//! Mist's par sheet (`docs/build/par/mist.md`) against the chain: every row's payout and exact
//! expected cost equal the catalogue of game 101, each is proved by enumerating all 416 × 415
//! ordered deals through the rules module itself, and the seed's deals have the sheet's chances.
//! Mist's depth bets (LOW, FOOT, SUMMIT; MECHANICS 3.2) are held to the sheet's own table the
//! same way, every book of the seven kinds is reserved its true worst over every deal, and every
//! stake the house takes settles them exactly.

use mine_core::keccak256;
use mine_house::draw::Draws;
use mine_house::games::{self, dt, Bet, DRAGON_TIGER};
use mine_house::round;
use mine_kernel::MINE;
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
    pays: u128,
    wins: u128,
    ret: (u128, u128),
    c: (u128, u128),
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/mist.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/mist.md");
    let body = text
        .split("<!-- par:mist:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:mist:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("dragon-tiger."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                kind: c[2].parse().unwrap(),
                wager: c[3].to_string(),
                pays: c[4].trim_end_matches(":1").parse().unwrap(),
                wins: c[5].parse().unwrap(),
                ret: frac(c[6]),
                c: frac(c[7]),
            }
        })
        .collect()
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 4, "LEFT, RIGHT, TIE, SUITED TIE");
    let game = games::game(DRAGON_TIGER).unwrap();
    // The engine's four bets; the depth bets (rows `mist.*`) have their own table, below.
    let cat: Vec<_> = game
        .catalogue()
        .into_iter()
        .filter(|e| e.wager.starts_with("dragon-tiger."))
        .collect();
    assert_eq!(cat.len(), 4);
    // Every ordered deal of two of the 416 positions of a fresh 8-deck shoe.
    let cards: Vec<[u8; 2]> = (0..416u32)
        .map(|x| {
            let c = mine_house::draw::card_at(x);
            [c.rank, c.suit]
        })
        .collect();
    for row in &rows {
        let e = cat
            .iter()
            .find(|e| e.kind == row.kind)
            .expect("the row's bet");
        assert_eq!(e.wager, row.wager);
        assert_eq!(e.pays, row.pays);
        assert_eq!((e.edge.num, e.edge.den), reduced(row.c.0, row.c.1));
        // The engine's law row says the same.
        let l = mine_edge_rules::law::law(e.wager).unwrap();
        assert_eq!(l.edge, e.edge);
        // A stake of 2 makes the half back on a tie whole.
        let (mut back, mut wins, mut cases) = (0u128, 0u128, 0u128);
        for (i, a) in cards.iter().enumerate() {
            for (j, b) in cards.iter().enumerate() {
                if i == j {
                    continue;
                }
                let r = game
                    .settle(
                        &[Bet {
                            kind: e.kind,
                            amount: 2,
                        }],
                        &[a[0], a[1], b[0], b[1]],
                    )
                    .unwrap()[0];
                back += r;
                wins += u128::from(r > 2);
                cases += 1;
            }
        }
        // Wins in 415: of 416 × 415 deals, wins / 416.
        assert_eq!(wins % 416, 0);
        assert_eq!(wins / 416, row.wins, "{}", e.label);
        assert_eq!(
            reduced(back, 2 * cases),
            reduced(row.ret.0, row.ret.1),
            "{}",
            e.label
        );
        assert_eq!(
            reduced(2 * cases - back, 2 * cases),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
    }
}

#[test]
fn a_book_earns_its_bets_c_and_its_worst_case_nets_the_sides() {
    // LEFT 5, TIE 1, SUITED TIE 1: C = 5 × 31/830 + 43/415 + 58/415, in 10^-18 MINE, rounded down.
    let book = [
        Bet {
            kind: dt::DRAGON,
            amount: 5 * MINE,
        },
        Bet {
            kind: dt::TIE,
            amount: MINE,
        },
        Bet {
            kind: dt::SUITED_TIE,
            amount: MINE,
        },
    ];
    let q = round::quote(DRAGON_TIGER, &book).unwrap();
    let exact = 5 * MINE * 31 * 415 + MINE * 43 * 830 + MINE * 58 * 830;
    assert_eq!(q.cost, exact / (830 * 415));
    // The worst for the house: a suited tie, where TIE wins 11, SUITED TIE 50 and LEFT gives half.
    assert_eq!(q.max_profit, 11 * MINE + 50 * MINE - 5 * MINE / 2);
    // LEFT and RIGHT together never both win.
    let both = [
        Bet {
            kind: dt::DRAGON,
            amount: MINE,
        },
        Bet {
            kind: dt::TIGER,
            amount: MINE,
        },
    ];
    assert_eq!(round::quote(DRAGON_TIGER, &both).unwrap().max_profit, 0);
}

#[test]
fn deals_from_the_seed_have_the_sheets_chances() {
    // LEFT higher 192, RIGHT higher 192, a tie of two suits 24, of one suit 7, in 415.
    let n = 83_000u64;
    let mut classes = [0u64; 4];
    for i in 0..n {
        let s = keccak256(&[b"draupnir/mist/par".as_slice(), &i.to_be_bytes()].concat());
        let drawn = games::game(DRAGON_TIGER)
            .unwrap()
            .draw(&mut Draws::new(s, i, 0));
        let d = games::dragon_tiger::deal_of(&drawn).unwrap();
        classes[match d.dragon.rank.cmp(&d.tiger.rank) {
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Less => 1,
            _ if d.dragon.suit == d.tiger.suit => 3,
            _ => 2,
        }] += 1;
    }
    let per = n as f64 / 415.0;
    let x: f64 = classes
        .iter()
        .zip([192.0, 192.0, 24.0, 7.0])
        .map(|(o, e)| {
            let d = *o as f64 - e * per;
            d * d / (e * per)
        })
        .sum();
    // Three degrees of freedom: the 0.1% critical value is 16.27.
    assert!(x < 16.27, "chi-square {x}: {classes:?}");
}

// ---------------------------------------------------------------------------------------------
// The depth bets (MECHANICS 3.2; the sheet's "The depth bets").

mod depth {
    use super::{frac, gcd, reduced};
    use mine_house::games::dragon_tiger::{self, depth_of, Depth};
    use mine_house::games::{self, dt, Bet, DRAGON_TIGER, LEAST_BET, QUANTUM};
    use mine_house::round;
    use mine_kernel::MINE;
    use std::path::PathBuf;

    struct Row {
        label: String,
        kind: u64,
        wager: String,
        pays: (u128, u128),
        wins: u128,
        ret: (u128, u128),
        c: (u128, u128),
        pct: String,
    }

    fn sheet() -> Vec<Row> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/mist.md");
        let text = std::fs::read_to_string(&path).expect("docs/build/par/mist.md");
        let body = text
            .split("<!-- par:mist-depth:start -->")
            .nth(1)
            .unwrap()
            .split("<!-- par:mist-depth:end -->")
            .next()
            .unwrap();
        body.lines()
            .filter(|l| l.starts_with('|') && l.contains("mist."))
            .map(|l| {
                let c: Vec<&str> = l.split('|').map(str::trim).collect();
                let (n, d) = c[4].split_once(':').expect("n:d");
                Row {
                    label: c[1].to_string(),
                    kind: c[2].parse().unwrap(),
                    wager: c[3].to_string(),
                    pays: (n.parse().unwrap(), d.parse().unwrap()),
                    wins: c[5].parse().unwrap(),
                    ret: frac(c[6]),
                    c: frac(c[7]),
                    pct: c[8].to_string(),
                }
            })
            .collect()
    }

    /// Every ordered deal of two of the 416 positions of a fresh 8-deck shoe, as outcome bytes.
    fn every_deal() -> Vec<[u8; 4]> {
        let cards: Vec<[u8; 2]> = (0..416u32)
            .map(|x| {
                let c = mine_house::draw::card_at(x);
                [c.rank, c.suit]
            })
            .collect();
        let mut out = Vec::with_capacity(416 * 415);
        for (i, a) in cards.iter().enumerate() {
            for (j, b) in cards.iter().enumerate() {
                if i != j {
                    out.push([a[0], a[1], b[0], b[1]]);
                }
            }
        }
        out
    }

    /// C as a percentage to three places, rounded half up, as the sheet prints it.
    fn pct(c: (u128, u128)) -> String {
        let m = (c.0 * 1_000_000 / c.1 + 5) / 10;
        format!("{}.{:03}%", m / 1000, m % 1000)
    }

    #[test]
    fn the_depth_table_is_the_chains_catalogue_and_its_enumeration() {
        let rows = sheet();
        assert_eq!(rows.len(), 3, "LOW, FOOT, SUMMIT");
        let game = games::game(DRAGON_TIGER).unwrap();
        let cat = game.catalogue();
        // The whole catalogue: the engine's four, then the three depth bets, in id order.
        assert_eq!(
            cat.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6, 7]
        );
        let deals = every_deal();
        for row in &rows {
            let e = cat.iter().find(|e| e.kind == row.kind).expect("its bet");
            let x = Depth::of(row.kind).expect("a depth bet");
            assert_eq!(e.label.to_uppercase(), row.label);
            assert_eq!(e.wager, row.wager);
            assert_eq!(x.ratio(), row.pays);
            // The exact pay, and the best win per unit rounded up.
            let (n, d) = row.pays;
            assert_eq!(e.ratio, (d != 1).then_some((n, d)));
            assert_eq!(e.pays, n.div_ceil(d));
            assert!(e.pays < mine_kernel::house::TOP_RETURN, "the 1,000x cap");
            assert!(!e.half_on_tie && !e.removable);
            assert_eq!((e.edge.num, e.edge.den), reduced(row.c.0, row.c.1));
            assert_eq!(gcd(row.c.0, row.c.1), 1, "the sheet's C is in lowest terms");
            assert_eq!(pct(row.c), row.pct, "{}", row.label);
            // C is below 5%: none of the depth bets is listed above it.
            assert!(row.c.0 * 20 < row.c.1);
            // Its law: the catalogue's and the sheet's.
            let l = dragon_tiger::law(e.wager).expect("its law");
            assert_eq!(l.edge, e.edge);
            assert_eq!(l.max_profit, e.pays);
            // A stake of 20 makes every return whole (×33/10, ×18, ×129/20).
            let stake = 20u128;
            let (mut back, mut wins) = (0u128, 0u128);
            for o in &deals {
                let r = game
                    .settle(
                        &[Bet {
                            kind: e.kind,
                            amount: stake,
                        }],
                        o,
                    )
                    .unwrap()[0];
                assert!(r == 0 || r == stake * (n + d) / d);
                assert_eq!(r > 0, depth_of(o).unwrap()[(row.kind - 5) as usize]);
                back += r;
                wins += u128::from(r > 0);
            }
            let cases = deals.len() as u128;
            assert_eq!(cases, 416 * 415);
            // Win in 5395: of 416 × 415 = 32 × 5395 deals, wins / 32.
            assert_eq!(wins % 32, 0);
            assert_eq!(wins / 32, row.wins, "{}", row.label);
            assert_eq!(
                reduced(back, stake * cases),
                reduced(row.ret.0, row.ret.1),
                "{}",
                row.label
            );
            assert_eq!(
                reduced(stake * cases - back, stake * cases),
                reduced(row.c.0, row.c.1),
                "{}: C by enumeration",
                row.label
            );
            // The law's outcomes: losing and winning at their exact chances, summing to one, and
            // their mean net is -C.
            assert_eq!(l.outcomes.len(), 2);
            let (lose, win) = (l.outcomes[0], l.outcomes[1]);
            assert_eq!((lose.1.num, lose.1.den), (-1, 1));
            assert_eq!((win.1.num, win.1.den), (n as i128, d));
            assert_eq!(
                (win.0.num, win.0.den),
                reduced(wins, cases),
                "{}: the law's chance",
                row.label
            );
            assert_eq!((lose.0.num, lose.0.den), reduced(cases - wins, cases));
        }
    }

    #[test]
    fn the_engines_four_keep_their_ids_pays_and_c() {
        let cat = games::catalogue(DRAGON_TIGER);
        let old: Vec<_> = cat.iter().take(4).collect();
        assert_eq!(
            old.iter()
                .map(|e| (
                    e.kind,
                    e.wager,
                    e.pays,
                    e.ratio,
                    e.half_on_tie,
                    e.edge.num,
                    e.edge.den
                ))
                .collect::<Vec<_>>(),
            [
                (dt::DRAGON, "dragon-tiger.main", 1, None, true, 31, 830),
                (dt::TIGER, "dragon-tiger.main", 1, None, true, 31, 830),
                (dt::TIE, "dragon-tiger.tie", 11, None, false, 43, 415),
                (
                    dt::SUITED_TIE,
                    "dragon-tiger.suited_tie",
                    50,
                    None,
                    false,
                    58,
                    415
                ),
            ]
        );
    }

    /// The best profit of a book over every deal, by settling it on each.
    fn best_over_every_deal(bets: &[Bet], deals: &[[u8; 4]]) -> u128 {
        let game = games::game(DRAGON_TIGER).unwrap();
        let stake: u128 = bets.iter().map(|b| b.amount).sum();
        deals
            .iter()
            .map(|o| {
                let g: u128 = game.settle(bets, o).unwrap().iter().sum();
                g.saturating_sub(stake)
            })
            .max()
            .unwrap()
    }

    #[test]
    fn every_book_of_the_seven_kinds_is_reserved_its_worst_over_every_deal() {
        // Every distinct outcome: 52 × 52 cards for LEFT and RIGHT (a card may repeat in a shoe
        // of eight decks).
        let mut deals = Vec::new();
        for a in 1..=13u8 {
            for s in 0..4u8 {
                for b in 1..=13u8 {
                    for t in 0..4u8 {
                        deals.push([a, s, b, t]);
                    }
                }
            }
        }
        // Unequal stakes, on the quantum, so no bet's worth hides another's.
        let stake = |kind: u64| LEAST_BET + QUANTUM * u128::from(kind * kind + 3 * kind);
        let mut long = 0;
        for set in 1u32..128 {
            let bets: Vec<Bet> = (1..=7u64)
                .filter(|k| set & (1 << (k - 1)) != 0)
                .map(|kind| Bet {
                    kind,
                    amount: stake(kind),
                })
                .collect();
            let q = round::quote(DRAGON_TIGER, &bets).expect("the book quotes");
            assert_eq!(
                q.max_profit,
                best_over_every_deal(&bets, &deals),
                "book {set:#09b}"
            );
            assert_eq!(q.most_stake, q.stake);
            long += u32::from(q.long);
        }
        assert_eq!(long, 0, "no book of Mist is a long shot");
        // Examples the sheet states: FOOT, TIE and SUITED TIE at a suited tie of low cards;
        // SUMMIT alone at a king (it was not among the mains' four classes).
        let one = |kind| Bet { kind, amount: MINE };
        let q = round::quote(
            DRAGON_TIGER,
            &[one(dt::FOOT), one(dt::TIE), one(dt::SUITED_TIE)],
        )
        .unwrap();
        assert_eq!(q.max_profit, (17 + 11 + 50) * MINE);
        let q = round::quote(DRAGON_TIGER, &[one(dt::SUMMIT)]).unwrap();
        assert_eq!(q.max_profit, 109 * MINE / 20);
        let q = round::quote(DRAGON_TIGER, &[one(dt::LOW), one(dt::SUMMIT)]).unwrap();
        assert_eq!(q.max_profit, 109 * MINE / 20 - MINE);
    }

    #[test]
    fn every_stake_the_house_takes_settles_exactly() {
        // A stake is a whole number of 0.01 MINE from 0.1 MINE: every win is whole in 10^-18.
        let king = [13, 0, 2, 1];
        let aces = [1, 0, 1, 1];
        for q in (10u128..2_000).chain([10u128.pow(11), 10u128.pow(11) + 7]) {
            let amount = q * QUANTUM;
            for (x, o) in [
                (Depth::Low, aces),
                (Depth::Foot, aces),
                (Depth::Summit, king),
            ] {
                let (n, d) = x.ratio();
                assert_eq!(amount * (n + d) % d, 0);
                let r = games::game(DRAGON_TIGER)
                    .unwrap()
                    .settle(
                        &[Bet {
                            kind: x.kind(),
                            amount,
                        }],
                        &o,
                    )
                    .unwrap()[0];
                assert_eq!(r * d, amount * (n + d));
            }
        }
        // A product past u128 is refused, never wrapped.
        assert_eq!(Depth::Low.gross(u128::MAX), None);
        assert!(games::game(DRAGON_TIGER)
            .unwrap()
            .settle(
                &[Bet {
                    kind: dt::SUMMIT,
                    amount: u128::MAX
                }],
                &king
            )
            .is_none());
    }

    #[test]
    fn a_depth_book_earns_its_c_and_often_returns_on_two_rounds_in_three() {
        // LEFT 5, LOW 2, FOOT 1, SUMMIT 1: C exact in 10^-18 MINE, rounded down once.
        let book = [
            Bet {
                kind: dt::DRAGON,
                amount: 5 * MINE,
            },
            Bet {
                kind: dt::LOW,
                amount: 2 * MINE,
            },
            Bet {
                kind: dt::FOOT,
                amount: MINE,
            },
            Bet {
                kind: dt::SUMMIT,
                amount: MINE,
            },
        ];
        let q = round::quote(DRAGON_TIGER, &book).unwrap();
        // Over the common denominator 830 × 53950 × 1079 × 107900.
        let den = 830u128 * 53950 * 1079 * 107900;
        let num = 5 * 31 * (den / 830)
            + 2 * 2437 * (den / 53950)
            + 53 * (den / 1079)
            + 4829 * (den / 107900);
        assert_eq!(q.cost, MINE * num / den);
        // OFTEN: LEFT with LOW in halves returns something on 3571 deals in 5395 (MECHANICS 5's
        // 66%), at C 1113/26975.
        let game = games::game(DRAGON_TIGER).unwrap();
        let often = [
            Bet {
                kind: dt::DRAGON,
                amount: 10,
            },
            Bet {
                kind: dt::LOW,
                amount: 10,
            },
        ];
        let (mut hit, mut back, mut cases) = (0u128, 0u128, 0u128);
        for o in every_deal() {
            let g: u128 = game.settle(&often, &o).unwrap().iter().sum();
            hit += u128::from(g > 0);
            back += g;
            cases += 1;
        }
        assert_eq!(reduced(hit, cases), (3571, 5395));
        assert_eq!(reduced(20 * cases - back, 20 * cases), (1113, 26975));
    }
}

#[test]
fn deals_from_the_seed_have_the_depth_bets_chances() {
    // FOOT 285, LOW but not FOOT 1276, SUMMIT 799, none 3035, in 5395.
    let n = 107_900u64;
    let mut classes = [0u64; 4];
    for i in 0..n {
        let s = keccak256(&[b"draupnir/mist/depth".as_slice(), &i.to_be_bytes()].concat());
        let drawn = games::game(DRAGON_TIGER)
            .unwrap()
            .draw(&mut Draws::new(s, i, 0));
        let [low, foot, summit] = games::dragon_tiger::depth_of(&drawn).unwrap();
        classes[match (low, foot, summit) {
            (_, true, _) => 0,
            (true, false, _) => 1,
            (_, _, true) => 2,
            _ => 3,
        }] += 1;
    }
    let per = n as f64 / 5395.0;
    let x: f64 = classes
        .iter()
        .zip([285.0, 1276.0, 799.0, 3035.0])
        .map(|(o, e)| {
            let d = *o as f64 - e * per;
            d * d / (e * per)
        })
        .sum();
    // Three degrees of freedom: the 0.1% critical value is 16.27.
    assert!(x < 16.27, "chi-square {x}: {classes:?}");
}
