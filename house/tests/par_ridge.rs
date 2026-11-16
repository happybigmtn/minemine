//! Ridge's par sheet (`docs/build/par/ridge.md`) against the chain: every row's payout, C over its
//! life and C per working roll equal game 102's catalogue and rules, every bonus bet's paytable
//! and chances equal its ladder, and each bet's EDGE, credited roll by roll through the rules
//! module itself, is proved equal to its exact expected cost by solving the round's chain of
//! states exactly (every roll's 36 dice), also under take-downs and odds.
//!
//! The solver works on the graph of tables a book can reach under a policy. A bonus bet's state
//! comes back to itself over several rolls (the puck goes on at a point already made and off
//! again), so the graph has cycles: it is cut into strongly connected components, each solved
//! exactly as a small linear system in big rationals, the last first.

use mine_edge_rules::craps::Bet as E;
use mine_house::draw::Draws;
use mine_house::games::craps::{self, k, Bonus, Fate, Ridge, Table, ODDS, ROLL, SETTLE, TAKE};
use mine_house::games::{self, Bet, CRAPS};
use mine_house::{Game, Step};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{One, Zero};
use std::collections::HashMap;
use std::path::PathBuf;

type Q = BigRational;

fn q(n: i128, d: i128) -> Q {
    Q::new(BigInt::from(n), BigInt::from(d))
}

fn int(n: u128) -> Q {
    Q::from_integer(BigInt::from(n))
}

fn qs(s: &str) -> Q {
    let (n, d) = s.trim().split_once('/').unwrap_or((s.trim(), "1"));
    Q::new(n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

fn of(f: mine_edge_rules::law::Frac) -> Q {
    Q::new(BigInt::from(f.num), BigInt::from(f.den))
}

/// A bet's exact C over its life per unit.
fn life(b: Ridge) -> Q {
    let (n, d) = craps::life_exact(b);
    qs(&format!("{n}/{d}"))
}

// ---- the exact solver -----------------------------------------------------------------------------

/// What a table's state is to its future: each lamp's fate, point, odds, whether it has worked,
/// return and progress, and the puck.
fn key(t: &Table) -> String {
    let lamps: Vec<String> = t
        .lamps
        .iter()
        .map(|l| {
            format!(
                "{:?}{:?}{}{}{}/{}/{}/{}/{}/{}",
                l.fate,
                l.point,
                l.odds,
                l.rolls > 0,
                l.back,
                l.marks,
                l.stones,
                l.stake,
                l.banked,
                // Whether a press may still follow: it won on the latest roll.
                l.won_at.is_some_and(|w| w + 1 == t.rolls.len())
            )
        })
        .collect();
    format!("{}|{:?}|{}", lamps.join(","), t.puck, t.before)
}

fn cost(t: &Table) -> Q {
    t.charges
        .iter()
        .fold(Q::zero(), |a, c| a + int(c.amount) * of(c.edge))
}

type Policy<'a> = &'a dyn Fn(&Table) -> Option<u8>;
type Terminal<'a> = &'a dyn Fn(&Table) -> Vec<Q>;

/// The expectation from a table: C credited, what is added to the stake by odds, and the
/// terminal measures (by default what comes back).
#[derive(Clone, Debug, PartialEq)]
struct V {
    charged: Q,
    raised: Q,
    end: Vec<Q>,
}

impl V {
    fn flat(&self) -> Vec<Q> {
        let mut v = vec![self.charged.clone(), self.raised.clone()];
        v.extend(self.end.iter().cloned());
        v
    }
    fn unflat(v: Vec<Q>) -> V {
        let mut it = v.into_iter();
        V {
            charged: it.next().unwrap(),
            raised: it.next().unwrap(),
            end: it.collect(),
        }
    }
}

/// An edge out of a state: to a state, with its chance, the C credited on the way and what it
/// adds to the stake.
struct Edge {
    to: usize,
    p: Q,
    cost: Q,
    add: Q,
}

struct Graph {
    end: Vec<Option<Vec<Q>>>,
    edges: Vec<Vec<Edge>>,
}

fn explore(start: &Table, policy: Policy, terminal: Terminal) -> Graph {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut tables: Vec<Table> = Vec::new();
    let mut g = Graph {
        end: Vec::new(),
        edges: Vec::new(),
    };
    let mut push = |t: Table, tables: &mut Vec<Table>, g: &mut Graph| -> usize {
        let k = key(&t);
        if let Some(i) = index.get(&k) {
            return *i;
        }
        let i = tables.len();
        index.insert(k, i);
        tables.push(t);
        g.end.push(None);
        g.edges.push(Vec::new());
        i
    };
    push(start.clone(), &mut tables, &mut g);
    let mut at = 0;
    while at < tables.len() {
        let t = tables[at].clone();
        if t.done() {
            g.end[at] = Some(terminal(&t));
        } else if let Some(c) = policy(&t) {
            let add = t.allows(c).expect("the policy's choice is allowed");
            let mut n = t.clone();
            n.apply(c).unwrap();
            let to = push(n, &mut tables, &mut g);
            g.edges[at].push(Edge {
                to,
                p: Q::one(),
                cost: Q::zero(),
                add: int(add),
            });
        } else {
            assert_eq!(t.allows(ROLL), Ok(0));
            for d in 0..36u8 {
                let mut n = t.clone();
                n.apply(d).unwrap();
                let c = cost(&n);
                let to = push(n, &mut tables, &mut g);
                g.edges[at].push(Edge {
                    to,
                    p: q(1, 36),
                    cost: c,
                    add: Q::zero(),
                });
            }
        }
        at += 1;
    }
    g
}

/// Strongly connected components, each listed after every one it reaches (Tarjan's order).
fn components(g: &Graph) -> Vec<Vec<usize>> {
    let n = g.edges.len();
    let (mut index, mut low) = (vec![usize::MAX; n], vec![0; n]);
    let mut on = vec![false; n];
    let (mut stack, mut out, mut next) = (Vec::new(), Vec::new(), 0);
    // An explicit call stack: (node, edge position).
    for root in 0..n {
        if index[root] != usize::MAX {
            continue;
        }
        let mut call = vec![(root, 0usize)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on[root] = true;
        while let Some(&mut (v, ref mut e)) = call.last_mut() {
            if *e < g.edges[v].len() {
                let w = g.edges[v][*e].to;
                *e += 1;
                if index[w] == usize::MAX {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on[w] = true;
                    call.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if let Some(&(u, _)) = call.last() {
                    low[u] = low[u].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut c = Vec::new();
                    loop {
                        let w = stack.pop().unwrap();
                        on[w] = false;
                        c.push(w);
                        if w == v {
                            break;
                        }
                    }
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Solves `A x = b` exactly (several right-hand sides), by Gaussian elimination.
fn gauss(mut a: Vec<Vec<Q>>, mut b: Vec<Vec<Q>>) -> Vec<Vec<Q>> {
    let n = a.len();
    for col in 0..n {
        let piv = (col..n).find(|r| !a[*r][col].is_zero()).expect("regular");
        a.swap(col, piv);
        b.swap(col, piv);
        let inv = Q::one() / &a[col][col];
        for x in a[col].iter_mut() {
            *x *= &inv;
        }
        for x in b[col].iter_mut() {
            *x *= &inv;
        }
        let (pa, pb) = (a[col].clone(), b[col].clone());
        for (r, (ar, br)) in a.iter_mut().zip(b.iter_mut()).enumerate() {
            if r != col && !ar[col].is_zero() {
                let f = ar[col].clone();
                for (x, p) in ar.iter_mut().zip(&pa) {
                    *x -= &f * p;
                }
                for (x, p) in br.iter_mut().zip(&pb) {
                    *x -= &f * p;
                }
            }
        }
    }
    b
}

fn solve_graph(g: &Graph, measures: usize) -> Vec<V> {
    let n = g.edges.len();
    let mut val: Vec<Option<V>> = vec![None; n];
    for comp in components(g) {
        let pos: HashMap<usize, usize> = comp.iter().enumerate().map(|(i, v)| (*v, i)).collect();
        let m = comp.len();
        let width = 2 + measures;
        let mut a = vec![vec![Q::zero(); m]; m];
        let mut b = vec![vec![Q::zero(); width]; m];
        for (i, v) in comp.iter().enumerate() {
            a[i][i] += Q::one();
            if let Some(end) = &g.end[*v] {
                for (j, x) in end.iter().enumerate() {
                    b[i][2 + j] += x;
                }
                continue;
            }
            for e in &g.edges[*v] {
                b[i][0] += &e.p * &e.cost;
                b[i][1] += &e.p * &e.add;
                if let Some(j) = pos.get(&e.to) {
                    a[i][*j] -= &e.p;
                } else {
                    let w = val[e.to].as_ref().expect("solved before").flat();
                    for (c, x) in w.iter().enumerate() {
                        b[i][c] += &e.p * x;
                    }
                }
            }
        }
        for (i, x) in gauss(a, b).into_iter().enumerate() {
            val[comp[i]] = Some(V::unflat(x));
        }
    }
    val.into_iter().map(|v| v.unwrap()).collect()
}

/// The expectation of a book under a policy, from a fresh round, with terminal measures.
fn expect_with(bets: &[Bet], policy: Policy, terminal: Terminal, measures: usize) -> V {
    let t = Table::new(bets).unwrap();
    let g = explore(&t, policy, terminal);
    solve_graph(&g, measures).swap_remove(0)
}

/// The expected C credited and the expected loss of a book under a policy, from a table (a book
/// that joined a hand in progress, say).
fn expect_from(t: &Table, bets: &[Bet], policy: Policy) -> (Q, Q) {
    let back: Terminal = &|t| {
        vec![t
            .returns()
            .unwrap()
            .iter()
            .fold(Q::zero(), |a, r| a + int(*r))]
    };
    let v = solve_graph(&explore(t, policy, back), 1).swap_remove(0);
    let staked = bets.iter().fold(Q::zero(), |a, b| a + int(b.amount)) + &v.raised;
    (v.charged, staked - &v.end[0])
}

/// The expected C credited and the expected loss of a book under a policy, from a fresh round.
fn expect(bets: &[Bet], policy: Policy) -> (Q, Q) {
    let back: Terminal = &|t| {
        vec![t
            .returns()
            .unwrap()
            .iter()
            .fold(Q::zero(), |a, r| a + int(*r))]
    };
    let v = expect_with(bets, policy, back, 1);
    let staked = bets.iter().fold(Q::zero(), |a, b| a + int(b.amount)) + &v.raised;
    (v.charged, staked - &v.end[0])
}

/// A stake every payout and odds ratio divides.
const S: u128 = 9_240 * 1_000_000;

/// How far below its exact C a book's EDGE may be: each bonus bet's C is credited as whole units
/// and the rest in 10^-18 of a unit, rounded down, once.
fn slack(bets: &[Bet]) -> Q {
    let n = bets
        .iter()
        .filter(|b| matches!(craps::bet_of(b.kind), Some(Ridge::Bonus(_))))
        .count();
    q(n as i128, 1_000_000_000_000_000_000)
}

fn assert_credits(charged: &Q, lost: &Q, bets: &[Bet], what: &str) {
    let room = slack(bets);
    if room.is_zero() {
        assert_eq!(
            charged, lost,
            "{what}: the EDGE credited is the expected cost, exactly"
        );
    } else {
        let gap = lost - charged;
        assert!(
            gap >= Q::zero() && gap < room,
            "{what}: EDGE {charged} against an expected loss of {lost}"
        );
    }
}

// ---- the sheet ------------------------------------------------------------------------------------

#[derive(Debug)]
struct Row {
    kinds: Vec<u64>,
    wager: String,
    pays: Q,
    life: Q,
    per_roll: Option<Q>,
}

fn sheet_text() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/ridge.md");
    std::fs::read_to_string(&path).expect("docs/build/par/ridge.md")
}

fn between<'a>(text: &'a str, tag: &str) -> &'a str {
    text.split(&format!("<!-- par:{tag}:start -->"))
        .nth(1)
        .unwrap()
        .split(&format!("<!-- par:{tag}:end -->"))
        .next()
        .unwrap()
}

fn sheet() -> Vec<Row> {
    let text = sheet_text();
    between(&text, "ridge")
        .lines()
        .filter(|l| l.starts_with('|') && (l.contains("craps.") || l.contains("ridge.")))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let (n, d) = c[4].split_once(':').unwrap();
            Row {
                kinds: c[2].split(',').map(|x| x.trim().parse().unwrap()).collect(),
                wager: c[3].to_string(),
                pays: q(n.parse().unwrap(), d.parse().unwrap()),
                life: qs(c[6]),
                per_roll: (c[7] != "none").then(|| qs(c[7])),
            }
        })
        .collect()
}

fn beacons_catalogue_cost() -> Q {
    let text = sheet_text();
    let row = between(&text, "ridge-shown")
        .lines()
        .find(|line| line.starts_with("| Beacons |"))
        .expect("the sheet records BEACONS' displayed catalogue fraction");
    qs(row.split('|').nth(2).unwrap())
}

/// The ladder table: each bonus bet's rungs, what each pays and its exact chance.
fn ladder_sheet() -> Vec<(String, u8, Q, Q)> {
    let text = sheet_text();
    between(&text, "ridge-ladder")
        .lines()
        .filter(|l| l.starts_with('|') && l.contains("ridge."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let (n, d) = c[4].split_once(':').unwrap();
            (
                c[2].to_string(),
                c[3].parse().unwrap(),
                q(n.parse().unwrap(), d.parse().unwrap()),
                qs(c[5]),
            )
        })
        .collect()
}

fn game() -> &'static dyn Game {
    games::game(CRAPS).expect("Ridge is in the registry")
}

fn bonus_of(kind: u64) -> Option<Bonus> {
    match craps::bet_of(kind)? {
        Ridge::Bonus(b) => Some(b),
        _ => None,
    }
}

#[test]
fn the_new_yes_and_no_races_settle_and_credit_their_exact_cost() {
    // kind, total, YES, profit, lifetime cost, cost per working roll
    let cases = [
        (38, 2, true, (23, 4), (1, 28), (1, 144)),
        (39, 3, true, (14, 5), (1, 20), (1, 90)),
        (40, 11, true, (14, 5), (1, 20), (1, 90)),
        (41, 12, true, (23, 4), (1, 28), (1, 144)),
        (42, 2, false, (7, 50), (4, 175), (1, 225)),
        (43, 3, false, (3, 10), (1, 40), (1, 180)),
        (44, 11, false, (3, 10), (1, 40), (1, 180)),
        (45, 12, false, (7, 50), (4, 175), (1, 225)),
    ];
    let catalogue = game().catalogue();
    for (kind, total, yes, (n, d), (cn, cd), (rn, rd)) in cases {
        let entry = catalogue
            .iter()
            .find(|e| e.kind == kind)
            .unwrap_or_else(|| panic!("new bet {kind} is missing from the catalogue"));
        assert_eq!(entry.ratio, Some((n, d)), "{kind}: profit");
        assert_eq!(of(entry.edge), q(cn, cd), "{kind}: life cost");
        assert_eq!(
            games::QUANTUM * n % d,
            0,
            "{kind}: no payout rounding at any valid stake"
        );
        let bet = craps::bet_of(kind).expect("catalogue bet has rules");
        assert_eq!(craps::per_roll(bet).map(of), Some(q(rn, rd)));
        let book = [Bet { kind, amount: S }];
        for a in 1..=6u8 {
            for b in 1..=6u8 {
                let byte = 6 * (a - 1) + b - 1;
                let t = craps::replay(&book, &[byte]).expect("one roll replays");
                assert_eq!(cost(&t), int(S) * q(rn, rd), "{kind}: roll {a}+{b}");
                let lamp = &t.lamps[0];
                if a + b == total || a + b == 7 {
                    let wins = (a + b == total) == yes;
                    assert_eq!(lamp.fate, if wins { Fate::Won } else { Fate::Lost });
                    assert_eq!(lamp.back, if wins { S + S * n / d } else { 0 });
                } else {
                    assert_eq!(lamp.fate, Fate::Up, "{kind}: roll {a}+{b}");
                }
            }
        }
        let (credited, lost) = expect(&book, &|_| None);
        assert_eq!(lost, int(S) * q(cn, cd), "{kind}: expected loss");
        assert_eq!(credited, lost, "{kind}: EDGE equals expected loss");
        for amount in [
            games::LEAST_BET,
            games::LEAST_BET + games::QUANTUM,
            mine_kernel::MINE,
        ] {
            let legal = [Bet { kind, amount }];
            let quote = mine_house::round::quote(CRAPS, &legal).unwrap();
            assert_eq!(quote.max_profit * d, amount * n, "{kind}: exact payout");
            let (credited, lost) = expect(&legal, &|_| None);
            assert_eq!(
                lost,
                int(amount) * q(cn, cd),
                "{kind}: legal stake {amount}"
            );
            assert_eq!(credited, lost, "{kind}: EDGE on legal stake {amount}");
        }
    }
}

#[test]
fn any_craps_is_retired_without_reusing_its_id_or_breaking_old_records() {
    const RETIRED: u64 = 32;
    assert!(game().catalogue().iter().all(|entry| entry.kind != RETIRED));
    assert_eq!(
        mine_house::round::quote(
            CRAPS,
            &[Bet {
                kind: RETIRED,
                amount: mine_kernel::MINE,
            }],
        ),
        Err("house/no-such-bet")
    );
    // A record accepted before retirement still replays as Any Craps, not another bet.
    let old = [Bet {
        kind: RETIRED,
        amount: S,
    }];
    assert_eq!(game().settle(&old, &[0, SETTLE]), Some(vec![8 * S]));
    assert_eq!(game().settle(&old, &[5, SETTLE]), Some(vec![0]));
}

#[test]
fn a_fresh_yes_book_of_a_wins_return_costs_as_any_yes() {
    let kind = k::YES + 2; // YES 6
    let original = [Bet {
        kind,
        amount: 6 * mine_kernel::MINE,
    }];
    let won = craps::replay(&original, &[14]).unwrap().returns().unwrap()[0];
    assert_eq!(won, 13 * mine_kernel::MINE);
    let pressed = [Bet { kind, amount: won }];
    let quote = mine_house::round::quote(CRAPS, &pressed).unwrap();
    assert_eq!(quote.stake, won);
    assert_eq!(quote.cost, 0, "a YES is charged on each roll");
    let table = craps::replay(&pressed, &[14]).unwrap();
    assert_eq!(table.lamps[0].back, won + won * 7 / 6);
    assert_eq!(cost(&table), int(won) * q(1, 216));
}

#[test]
fn four_hard_ways_are_distinct_and_bonus_bets_cannot_be_added_after_a_roll() {
    let catalogue = game().catalogue();
    for (offset, total) in [4, 6, 8, 10].into_iter().enumerate() {
        let kind = k::HARD + offset as u64;
        let entry = catalogue.iter().find(|entry| entry.kind == kind).unwrap();
        assert!(entry.label.contains(&format!("Hard {total}")));
        assert_eq!(craps::bet_of(kind), Some(Ridge::Engine(E::Hard(total))));
    }

    let book: Vec<Bet> = [k::LOW, k::HIGH, k::WHOLE, k::BEACONS, k::CAIRN]
        .into_iter()
        .map(|kind| Bet { kind, amount: S })
        .collect();
    let shown = [2]; // 1 + 3 establishes a point without deciding a bonus.
    let table = craps::replay(&book, &shown).unwrap();
    for (i, lamp) in table.lamps.iter().enumerate() {
        assert_eq!(lamp.rolls, 1, "bonus {} entered before the first roll", i);
        assert_eq!(table.allows(TAKE + i as u8), Err("house/not-now"));
        assert_eq!(table.allows(ODDS + i as u8), Err("house/not-now"));
    }
    for choice in u8::MIN..=u8::MAX {
        assert!(
            game().raise(&book, 5 * S, &shown, choice).unwrap_or(0) == 0,
            "choice {choice} cannot add a bonus stake after a roll"
        );
    }
}

#[test]
fn line_and_come_odds_require_their_own_point_and_pay_true_odds_once() {
    let byte = |total: u8| {
        let first = total.saturating_sub(6).max(1);
        let second = total - first;
        6 * (first - 1) + second - 1
    };
    for (kind, dark, come) in [
        (k::PASS, false, false),
        (k::DONT_PASS, true, false),
        (k::COME, false, true),
        (k::DONT_COME, true, true),
    ] {
        for point in [4, 5, 6, 8, 9, 10] {
            let book = [
                Bet { kind, amount: S },
                Bet {
                    kind: k::CAIRN,
                    amount: S,
                },
            ];
            let mut table = Table::new(&book).unwrap();
            assert_eq!(table.allows(ODDS), Err("house/not-now"));
            if come {
                table.apply(byte(4)).unwrap();
                assert_eq!(table.allows(ODDS), Err("house/not-now"));
            }
            table.apply(byte(point)).unwrap();
            assert_eq!(table.lamps[0].point, Some(point));
            assert_eq!(table.allows(ODDS), Ok(S));
            table.apply(ODDS).unwrap();
            assert!(table.charges.is_empty(), "odds earn no EDGE");
            assert_eq!(table.allows(ODDS), Err("house/not-now"));
            table.apply(byte(if dark { 7 } else { point })).unwrap();
            let (n, d) = match (point, dark) {
                (4 | 10, false) => (2, 1),
                (4 | 10, true) => (1, 2),
                (5 | 9, false) => (3, 2),
                (5 | 9, true) => (2, 3),
                (_, false) => (6, 5),
                (_, true) => (5, 6),
            };
            assert_eq!(table.lamps[0].back, 3 * S + S * n / d, "{kind} on {point}");
        }
    }
}

#[test]
fn the_par_sheet_is_the_chains_catalogue() {
    let rows = sheet();
    let cat = game().catalogue();
    assert_eq!(cat.len() as u64, k::COUNT);
    let mut seen: Vec<u64> = rows.iter().flat_map(|r| r.kinds.clone()).collect();
    seen.sort();
    let catalogue_ids: Vec<u64> = cat.iter().map(|entry| entry.kind).collect();
    assert_eq!(seen, catalogue_ids, "every bet has one row");
    for r in &rows {
        for kind in &r.kinds {
            let e = cat.iter().find(|entry| entry.kind == *kind).unwrap();
            let b = craps::bet_of(*kind).unwrap();
            assert_eq!(e.kind, *kind);
            assert_eq!(e.wager, r.wager, "{kind}: par row");
            let (n, d) = e.ratio.unwrap();
            assert_eq!(q(n as i128, d as i128), r.pays, "{kind}: pays");
            assert_eq!(life(b), r.life, "{kind}: C over its life");
            if b == Ridge::Bonus(Bonus::Beacons) {
                // The catalogue shows the nearest 63-bit fraction; every credit uses the exact.
                assert_eq!(of(e.edge), beacons_catalogue_cost(), "BEACONS' displayed C");
                let gap = of(e.edge) - &r.life;
                let tiny = q(1, 10i128.pow(37));
                assert!(gap < tiny && -gap < tiny, "BEACONS shown within 10^-37");
            } else {
                assert_eq!(of(e.edge), r.life, "{kind}: the catalogue's C");
            }
            assert_eq!(craps::per_roll(b).map(of), r.per_roll, "{kind}: C per roll");
        }
    }
    // The ladders.
    let rungs = ladder_sheet();
    for row in ["ridge.steps", "ridge.whole", "ridge.beacons", "ridge.cairn"] {
        let want: Vec<(u8, Q, Q)> = craps::ladder_of(row)
            .unwrap()
            .iter()
            .map(|r| (r.at, q(r.pays.0 as i128, r.pays.1 as i128), qs(r.chance)))
            .collect();
        let got: Vec<(u8, Q, Q)> = rungs
            .iter()
            .filter(|r| r.0 == row)
            .map(|r| (r.1, r.2.clone(), r.3.clone()))
            .collect();
        assert_eq!(got, want, "{row}: the sheet's ladder");
    }
}

#[test]
fn every_bet_earns_edge_at_its_exact_expected_cost() {
    let roll: Policy = &|_| None;
    for kind in game().catalogue().into_iter().map(|entry| entry.kind) {
        let b = craps::bet_of(kind).unwrap();
        let bets = [Bet { kind, amount: S }];
        let (charged, lost) = expect(&bets, roll);
        let want = int(S) * life(b);
        // A Come waits for the puck, then is a Pass Line bet: the same life.
        assert_eq!(lost, want, "{kind} {b:?}: the expected loss is the par row");
        assert_credits(&charged, &lost, &bets, &format!("{kind} {b:?}"));
        // A YES, NO or Hard way: its C per roll times its expected working rolls.
        if let Some(pr) = craps::per_roll(b) {
            let ways = |t: u8| 6 - (7i128 - t as i128).abs();
            let decide = match b {
                Ridge::Engine(E::Win(t) | E::Lose(t) | E::Hard(t)) | Ridge::Press(t) => ways(t) + 6,
                _ => unreachable!(),
            };
            assert_eq!(
                of(pr) * q(36, decide),
                life(b),
                "{kind}: per roll × rolls = life"
            );
        }
    }
}

#[test]
fn every_rung_of_every_bonus_bet_has_its_exact_chance() {
    let roll: Policy = &|_| None;
    for kind in [k::LOW, k::HIGH, k::WHOLE, k::BEACONS, k::CAIRN] {
        let b = bonus_of(kind).unwrap();
        let rungs = craps::ladder(b);
        let at: Terminal = &|t| {
            let l = &t.lamps[0];
            rungs
                .iter()
                .map(|r| {
                    if l.fate == Fate::Won && l.progress() == r.at {
                        Q::one()
                    } else {
                        Q::zero()
                    }
                })
                .collect()
        };
        let v = expect_with(&[Bet { kind, amount: S }], roll, at, rungs.len());
        for (r, p) in rungs.iter().zip(&v.end) {
            assert_eq!(*p, qs(r.chance), "{b:?} at {}", r.at);
        }
        // And the ladder prices the bet: 1 − Σ chance × (pays + 1) is its C.
        let back = rungs.iter().fold(Q::zero(), |a, r| {
            a + qs(r.chance) * (q(r.pays.0 as i128, r.pays.1 as i128) + Q::one())
        });
        assert_eq!(
            Q::one() - back,
            life(Ridge::Bonus(b)),
            "{b:?}: its C from its ladder"
        );
    }
}

#[test]
fn take_downs_and_odds_keep_edge_exact() {
    // Take every removable bet down after its first working roll, if it is still up.
    let take: Policy = &|t| {
        (0..t.lamps.len() as u8)
            .find(|i| {
                let l = &t.lamps[*i as usize];
                l.rolls >= 1 && t.allows(TAKE + i).is_ok()
            })
            .map(|i| TAKE + i)
    };
    // Take odds behind every contract as soon as it has its point.
    let odds: Policy = &|t| {
        (0..t.lamps.len() as u8)
            .find(|i| t.allows(ODDS + i).is_ok())
            .map(|i| ODDS + i)
    };
    // A Come taken down while it waits: nothing at risk, nothing credited.
    let come_off: Policy =
        &|t| (t.lamps[0].fate == Fate::Waiting && !t.rolls.is_empty()).then_some(TAKE);
    for kind in game().catalogue().into_iter().map(|entry| entry.kind) {
        let bets = [Bet { kind, amount: S }];
        for (name, p) in [("take", take), ("odds", odds)] {
            let (charged, lost) = expect(&bets, p);
            assert_credits(&charged, &lost, &bets, &format!("{kind} under {name}"));
        }
    }
    for kind in [k::COME, k::DONT_COME] {
        let bets = [
            Bet { kind, amount: S },
            Bet {
                kind: k::FIELD,
                amount: S,
            },
        ];
        let (charged, lost) = expect(&bets, come_off);
        assert_eq!(charged, lost, "{kind} taken down while waiting");
    }
    // Mixed books, odds on everything, and the YES and NO taken down after two rolls.
    let mixed: Policy = &|t| {
        if let Some(i) = (0..t.lamps.len() as u8).find(|i| t.allows(ODDS + i).is_ok()) {
            return Some(ODDS + i);
        }
        (0..t.lamps.len() as u8)
            .find(|i| t.lamps[*i as usize].rolls >= 2 && t.allows(TAKE + i).is_ok())
            .map(|i| TAKE + i)
    };
    let b = |kind| Bet { kind, amount: S };
    let books: [Vec<Bet>; 3] = [
        vec![b(k::PASS), b(k::YES + 2), b(k::NO), b(k::HARD + 1)],
        // A bonus bet rides through odds and take-downs of the rest.
        vec![b(k::PASS), b(k::YES + 2), b(k::HARD + 1), b(k::BEACONS)],
        vec![
            b(k::DONT_PASS),
            b(k::NO + 3),
            b(k::CAIRN),
            b(k::LOW),
            b(k::NEXT + 2),
        ],
    ];
    for book in &books {
        let (charged, lost) = expect(book, mixed);
        assert_credits(
            &charged,
            &lost,
            book,
            "a mixed book with odds and take-downs",
        );
        let (charged, lost) = expect(book, &|_| None);
        let want = book.iter().fold(Q::zero(), |a, x| {
            a + int(x.amount) * life(craps::bet_of(x.kind).unwrap())
        });
        assert_eq!(lost, want, "a mixed book left up: the sum of its par rows");
        assert_credits(&charged, &lost, book, "a mixed book left up");
    }
}

/// A book of one bet, rolled on the given totals as doubles where it can (`(a, b)` pairs).
fn rolled(kind: u64, rolls: &[(u8, u8)]) -> Table {
    let mut t = Table::new(&[Bet { kind, amount: S }]).unwrap();
    for (a, b) in rolls {
        t.apply(6 * (a - 1) + (b - 1)).unwrap();
    }
    t
}

#[test]
fn bonus_bets_settle_on_every_path() {
    let won = |t: &Table, x: u128| {
        assert_eq!(t.lamps[0].fate, Fate::Won);
        assert_eq!(t.lamps[0].back, S * x);
    };
    let lost = |t: &Table| {
        assert_eq!(t.lamps[0].fate, Fate::Lost);
        assert_eq!(t.lamps[0].back, 0);
    };
    let up = |t: &Table| assert_eq!(t.lamps[0].fate, Fate::Up);
    // LOW: 2, 3, 4, 5, 6 in any order, repeats and other totals between, before any 7.
    let t = rolled(k::LOW, &[(1, 1), (1, 2), (6, 6), (2, 2), (1, 1), (2, 3)]);
    up(&t);
    assert_eq!(t.lamps[0].marks, (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5));
    won(
        &rolled(
            k::LOW,
            &[(1, 1), (1, 2), (6, 6), (2, 2), (1, 1), (2, 3), (3, 3)],
        ),
        34,
    );
    lost(&rolled(k::LOW, &[(1, 1), (1, 2), (2, 2), (2, 3), (3, 4)]));
    lost(&rolled(k::LOW, &[(3, 4)]));
    // HIGH, and WHOLE over both halves.
    won(
        &rolled(k::HIGH, &[(2, 6), (3, 6), (5, 5), (5, 6), (6, 6)]),
        34,
    );
    lost(&rolled(k::HIGH, &[(2, 6), (1, 6)]));
    let lowhigh = [
        (1, 1),
        (1, 2),
        (2, 2),
        (2, 3),
        (3, 3),
        (2, 6),
        (3, 6),
        (5, 5),
        (5, 6),
    ];
    let t = rolled(k::WHOLE, &lowhigh);
    up(&t);
    assert_eq!(t.lamps[0].progress(), 9);
    won(
        &rolled(k::WHOLE, &[lowhigh.as_slice(), &[(6, 6)]].concat()),
        171,
    );
    lost(&rolled(k::WHOLE, &[lowhigh.as_slice(), &[(1, 6)]].concat()));
    // BEACONS: a come-out 7 or craps does not end it; a point made lights its beacon; the
    // seven-out pays by how many are lit.
    let made = |p: u8| {
        let (a, b) = (p / 2, p - p / 2);
        [(a, b), (a, b)]
    };
    let mut path = vec![(3, 4), (1, 1), (5, 6)];
    for p in [4, 5, 6] {
        path.extend(made(p));
    }
    let t = rolled(k::BEACONS, &path);
    up(&t);
    assert_eq!(t.lamps[0].progress(), 3);
    // The same point made again lights nothing new.
    let again = rolled(k::BEACONS, &[path.as_slice(), &made(4)].concat());
    assert_eq!(again.lamps[0].progress(), 3);
    // A come-out 7 with three lit: nothing.
    up(&rolled(k::BEACONS, &[path.as_slice(), &[(3, 4)]].concat()));
    // The seven-out: three lit pays 2:1.
    won(
        &rolled(k::BEACONS, &[path.as_slice(), &[(4, 4), (3, 4)]].concat()),
        3,
    );
    // Two lit, then the seven-out: lost.
    lost(&rolled(
        k::BEACONS,
        &[made(4).as_slice(), &made(9), &[(4, 4), (3, 4)]].concat(),
    ));
    // The first point, then the seven-out: lost.
    lost(&rolled(k::BEACONS, &[(2, 2), (3, 4)]));
    let mut four = path.clone();
    four.extend(made(8));
    won(
        &rolled(k::BEACONS, &[four.as_slice(), &[(4, 6), (1, 6)]].concat()),
        26,
    );
    let mut five = four.clone();
    five.extend(made(9));
    won(
        &rolled(k::BEACONS, &[five.as_slice(), &[(4, 6), (1, 6)]].concat()),
        251,
    );
    // The sixth: 999:1 at once, the top return the house allows.
    let mut six = five.clone();
    six.extend(made(10));
    won(&rolled(k::BEACONS, &six), 1000);
    // CAIRN: come-out 7 and 11 win the line, a point made wins it; craps on the come-out loses the
    // line but not the hand; the seven-out pays by the stones.
    let t = rolled(k::CAIRN, &[(3, 4), (5, 6), (1, 1), (2, 2), (2, 2)]);
    up(&t);
    assert_eq!(t.lamps[0].stones, 3);
    won(
        &rolled(
            k::CAIRN,
            &[(3, 4), (5, 6), (1, 1), (2, 2), (2, 2), (4, 4), (3, 4)],
        ),
        2,
    );
    lost(&rolled(k::CAIRN, &[(3, 4), (5, 6), (4, 4), (3, 4)]));
    let mut eleven = Vec::new();
    for _ in 0..10 {
        eleven.push((3, 4));
    }
    let t = rolled(k::CAIRN, &eleven);
    up(&t);
    assert_eq!(t.lamps[0].stones, 10);
    won(
        &rolled(k::CAIRN, &[eleven.as_slice(), &[(5, 6)]].concat()),
        101,
    );
    // NEXT on a middle total: that total on the next roll, any way.
    for (kind, t, x) in [
        (k::NEXT, 4u8, (19u128, 2u128)),
        (k::NEXT + 2, 6, (11, 2)),
        (k::NEXT + 4, 9, (7, 1)),
    ] {
        for a in 1..=6u8 {
            for b in 1..=6u8 {
                let r = rolled(kind, &[(a, b)]);
                if a + b == t {
                    assert_eq!(r.lamps[0].fate, Fate::Won);
                    assert_eq!(r.lamps[0].back, S + S * x.0 / x.1);
                } else {
                    lost(&r);
                }
            }
        }
    }
    // A bonus bet never comes down.
    let t = rolled(k::BEACONS, &[(2, 2)]);
    assert_eq!(t.allows(TAKE), Err("house/not-now"));
    assert_eq!(t.allows(ODDS), Err("house/not-now"));
}

#[test]
fn the_reservation_covers_the_worst_case() {
    let g = game();
    // BEACONS returns 1,000 times its stake at most: the top return the house allows.
    let w = g
        .worst(&[Bet {
            kind: k::BEACONS,
            amount: S,
        }])
        .unwrap();
    assert_eq!((w.most_stake, w.max_profit), (S, 999 * S));
    let q = mine_house::round::quote(
        CRAPS,
        &[Bet {
            kind: k::BEACONS,
            amount: 10u128.pow(17),
        }],
    )
    .unwrap();
    assert!(
        q.long,
        "a bet above 100 times is a long shot, held to A1 at 0.5%"
    );
    let q = mine_house::round::quote(
        CRAPS,
        &[Bet {
            kind: k::LOW,
            amount: 10u128.pow(17),
        }],
    )
    .unwrap();
    assert!(!q.long);
    for e in g.catalogue() {
        assert!(
            e.pays < mine_kernel::house::TOP_RETURN,
            "{}: within 1,000 times",
            e.kind
        );
    }
}

#[test]
fn the_rules_module_runs_rounds_as_the_table_replays_them() {
    let g = game();
    let b = |kind| Bet { kind, amount: S };
    let book = vec![
        b(k::PASS),
        b(k::COME),
        b(k::FIELD),
        b(k::YES + 3), // YES 8
        b(k::NO + 5),  // NO 10
        b(k::HARD),    // Hard 4
        b(k::SEVEN),
        b(k::NEXT + 1),  // NEXT 5
        b(k::YES_OUTER), // YES 2
        b(k::LOW),
        b(k::HIGH),
        b(k::WHOLE),
        b(k::BEACONS),
        b(k::CAIRN),
    ];
    let w = g.worst(&book).unwrap();
    assert_eq!(
        w.most_stake,
        16 * S,
        "fourteen stakes and 1x odds on the two contracts"
    );
    let mut settled = 0;
    let mut bonus_won = 0;
    for r in 0..400u64 {
        let seed = mine_core::keccak256(&r.to_be_bytes());
        let mut step = g.open(&book, &mut Draws::new(seed, r, 0)).unwrap();
        let mut stake = book.iter().map(|b| b.amount).sum::<u128>();
        for s in 1..100_000u32 {
            match step {
                Step::Done { outcome, returns } => {
                    assert_eq!(outcome.last(), Some(&SETTLE));
                    assert_eq!(
                        g.settle(&book, &outcome),
                        Some(returns.clone()),
                        "a record settles again by its outcome"
                    );
                    let profit = returns.iter().sum::<u128>().saturating_sub(stake);
                    assert!(profit <= w.max_profit, "no path wins past the worst case");
                    assert!(stake <= w.most_stake);
                    bonus_won += returns[9..].iter().filter(|x| **x > 0).count();
                    settled += 1;
                    break;
                }
                Step::Open {
                    ref shown,
                    ref charges,
                } => {
                    let t = craps::replay(&book, shown).expect("what is shown replays");
                    assert_eq!(
                        &t.charges, charges,
                        "a step's C is the table's for its event"
                    );
                    assert!(
                        mine_house::round::cost_of(charges).is_some(),
                        "a step's C sums"
                    );
                    let choice = if t.done() {
                        assert_eq!(g.timeout(&book, shown), mine_house::Timeout::Choose(SETTLE));
                        SETTLE
                    } else if let Some(i) =
                        (0..book.len() as u8).find(|i| t.allows(ODDS + i).is_ok())
                    {
                        ODDS + i
                    } else {
                        // A bet waiting at the near edge comes down once the round has waited
                        // `IDLE_MS` (the money path review, finding 1); bets that all work wait.
                        let rule = if t.waiting() {
                            mine_house::Timeout::Choose(craps::IDLE)
                        } else {
                            mine_house::Timeout::Wait
                        };
                        assert_eq!(g.timeout(&book, shown), rule, "bets up: it waits");
                        ROLL
                    };
                    let add = g.raise(&book, stake, shown, choice).unwrap();
                    stake += add;
                    step = g
                        .act(&book, stake, shown, choice, &mut Draws::new(seed, r, s))
                        .unwrap();
                }
            }
        }
    }
    assert_eq!(settled, 400);
    assert!(bonus_won > 0, "some bonus bet won in 400 hands");
    // Choices the table does not allow are refused.
    let t = craps::replay(&book, &[0]).unwrap(); // 1 + 1: Pass loses, Field wins double, Seven loses
    assert_eq!(
        t.allows(TAKE),
        Err("house/not-now"),
        "a Pass Line bet never comes down"
    );
    assert!(t.allows(TAKE + 1).is_ok(), "a waiting Come may come down");
    assert!(t.allows(TAKE + 3).is_ok(), "a YES may come down");
    assert_eq!(
        t.allows(ODDS),
        Err("house/not-now"),
        "no odds behind a decided contract"
    );
    assert_eq!(t.allows(SETTLE), Err("house/not-now"), "bets are up");
    assert_eq!(t.lamps[2].fate, Fate::Won);
    assert_eq!(t.lamps[2].back, 3 * S, "the Field pays 2:1 on a 2");
    assert_eq!(t.lamps[8].back, S + 23 * S / 4, "YES 2 pays 23:4");
    assert_eq!(t.lamps[9].marks, 1 << 2, "LOW lights the 2");
}

// ---- YES PRESSING, books that join a hand, and the hand's story -----------------------------------

/// A stake every pressed amount and every win of a YES PRESSING divides exactly: 9 MINE.
const P: u128 = 900 * games::QUANTUM;

/// The pressing kinds, each with its total.
fn pressing() -> Vec<(u64, u8)> {
    let mut v: Vec<(u64, u8)> = craps::POINTS
        .iter()
        .enumerate()
        .map(|(i, t)| (k::PRESSING + i as u64, *t))
        .collect();
    v.extend(
        craps::OUTER_TOTALS
            .iter()
            .enumerate()
            .map(|(i, t)| (k::PRESSING_OUTER + i as u64, *t)),
    );
    v
}

/// The plain YES on a total.
fn plain_yes(t: u8) -> u64 {
    match craps::POINTS.iter().position(|p| *p == t) {
        Some(i) => k::YES + i as u64,
        None => k::YES_OUTER + craps::OUTER_TOTALS.iter().position(|p| *p == t).unwrap() as u64,
    }
}

/// A roll of a total, as dice: the lower die as low as it can be.
fn byte_of(total: u8) -> u8 {
    let a = total.saturating_sub(6).max(1);
    6 * (a - 1) + (total - a) - 1
}

/// Every table a book can reach under every choice the rules allow at each step (every take-down,
/// odds, press and roll), with every roll's 36 dice: the most any path returns.
fn most_returned(start: &Table) -> u128 {
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut stack = vec![start.clone()];
    let mut most = 0u128;
    while let Some(t) = stack.pop() {
        if seen.insert(key(&t), ()).is_some() {
            continue;
        }
        if t.done() {
            most = most.max(t.returns().unwrap().iter().sum());
        }
        let n = t.lamps.len() as u8;
        let mut choices: Vec<u8> = Vec::new();
        for i in 0..n {
            choices.extend([TAKE + i, ODDS + i, craps::PRESS + i]);
        }
        for c in choices {
            if t.allows(c).is_ok() {
                let mut x = t.clone();
                x.apply(c).unwrap();
                stack.push(x);
            }
        }
        if t.allows(ROLL).is_ok() {
            for d in 0..36u8 {
                let mut x = t.clone();
                x.apply(d).unwrap();
                stack.push(x);
            }
        }
    }
    most
}

#[test]
fn yes_pressing_pays_and_costs_as_its_yes_and_reserves_every_press() {
    let cat = game().catalogue();
    for (kind, t) in pressing() {
        let e = cat
            .iter()
            .find(|e| e.kind == kind)
            .expect("in the catalogue");
        let yes = cat.iter().find(|e| e.kind == plain_yes(t)).unwrap();
        assert_eq!(e.ratio, yes.ratio, "{kind}: pays as YES {t}");
        assert_eq!(e.edge, yes.edge, "{kind}: costs as YES {t}");
        assert_eq!(e.wager, yes.wager, "{kind}: YES {t}'s par row");
        assert!(e.removable);
        let b = craps::bet_of(kind).unwrap();
        assert_eq!(b, Ridge::Press(t));
        assert_eq!(
            craps::per_roll(b),
            craps::per_roll(Ridge::Engine(E::Win(t)))
        );
        // The plain YES is unchanged: it reserves one win.
        let w = game()
            .worst(&[Bet {
                kind: plain_yes(t),
                amount: P,
            }])
            .unwrap();
        let (n, d) = E::Win(t).best_ratio();
        assert_eq!(w.max_profit, P * n / d, "YES {t} reserves one win");
        // A YES PRESSING reserves its whole chain of presses, and no path wins more.
        for amount in [
            games::LEAST_BET,
            games::LEAST_BET + games::QUANTUM,
            mine_kernel::MINE,
            P,
        ] {
            let book = [Bet { kind, amount }];
            let w = game().worst(&book).unwrap();
            assert_eq!(
                w.most_stake, amount,
                "a press takes no MINE from the account"
            );
            assert_eq!(w.max_profit, craps::press_chain(t, amount).unwrap());
            let most = most_returned(&Table::new(&book).unwrap());
            assert_eq!(
                most - amount,
                w.max_profit,
                "{kind} at {amount}: the worst case is the most any path wins"
            );
            let q = mine_house::round::quote(CRAPS, &book).unwrap();
            assert!(!q.long, "a pressed YES is no long shot");
            assert!(w.max_profit < 999 * amount, "within 1,000 times");
        }
    }
}

#[test]
fn press_puts_stake_and_winnings_back_up_to_four_times_the_first_stake() {
    // YES 6 PRESSING at 9 MINE: a 6 wins 10.5, so 19.5 goes back up; a 6 again wins 22.75,
    // 42.25 back: 36 (four times 9) goes up and 6.25 is kept; a 6 again wins 42 and it is done.
    let kind = k::PRESSING + 2;
    let book = [Bet { kind, amount: P }];
    let six = byte_of(6);
    let mut t = Table::new(&book).unwrap();
    assert_eq!(
        t.allows(craps::PRESS),
        Err("house/not-now"),
        "nothing has won"
    );
    t.apply(six).unwrap();
    assert_eq!(t.lamps[0].fate, Fate::Won);
    assert_eq!(t.lamps[0].back, P + P * 7 / 6);
    assert!(t.done() && t.pressable());
    assert_eq!(
        game().wait_ms(&book, &t.events),
        craps::PRESS_MS,
        "a press may follow"
    );
    assert_eq!(
        t.allows(craps::PRESS),
        Ok(0),
        "a press adds nothing to the round's stake"
    );
    t.apply(craps::PRESS).unwrap();
    assert_eq!((t.lamps[0].stake, t.lamps[0].banked), (P * 13 / 6, 0));
    assert_eq!(t.lamps[0].fate, Fate::Up);
    assert!(
        t.charges.is_empty(),
        "a press is charged nothing: its rolls are"
    );
    t.apply(six).unwrap();
    assert_eq!(
        cost(&t),
        int(P * 13 / 6) * q(1, 216),
        "C per roll on what is up"
    );
    t.apply(craps::PRESS).unwrap();
    let back = P * 13 / 6 + P * 13 / 6 * 7 / 6;
    assert_eq!((t.lamps[0].stake, t.lamps[0].banked), (4 * P, back - 4 * P));
    t.apply(six).unwrap();
    assert_eq!(
        t.allows(craps::PRESS),
        Err("house/not-now"),
        "at four times it is done"
    );
    assert_eq!(
        t.returns().unwrap(),
        vec![4 * P + 4 * P * 7 / 6 + back - 4 * P]
    );
    assert_eq!(
        t.returns().unwrap()[0] - P,
        craps::press_chain(6, P).unwrap(),
        "the path that presses every time is the worst case"
    );
    // Its record settles again by its outcome.
    let mut outcome = t.events.clone();
    outcome.push(SETTLE);
    assert_eq!(game().settle(&book, &outcome), t.returns());
    // A pressed YES that then loses returns what its press kept.
    let mut t = Table::new(&book).unwrap();
    t.apply(six).unwrap();
    t.apply(craps::PRESS).unwrap();
    t.apply(six).unwrap();
    t.apply(craps::PRESS).unwrap();
    t.apply(byte_of(7)).unwrap();
    assert_eq!(t.returns().unwrap(), vec![back - 4 * P]);
    // Taken down after a press: its stake and what was kept.
    let mut t = Table::new(&book).unwrap();
    t.apply(six).unwrap();
    t.apply(craps::PRESS).unwrap();
    t.apply(TAKE).unwrap();
    assert_eq!(t.returns().unwrap(), vec![P * 13 / 6]);
    // The plain YES cannot be pressed.
    let mut t = Table::new(&[Bet {
        kind: k::YES + 2,
        amount: P,
    }])
    .unwrap();
    t.apply(six).unwrap();
    assert_eq!(t.allows(craps::PRESS), Err("house/not-now"));
    assert_eq!(
        game().wait_ms(
            &[Bet {
                kind: k::YES + 2,
                amount: P
            }],
            &t.events
        ),
        1
    );
    // A pressed stake is a whole number of 0.01 MINE; the rest is kept.
    let small = [Bet {
        kind,
        amount: games::LEAST_BET,
    }];
    let mut t = Table::new(&small).unwrap();
    t.apply(six).unwrap();
    t.apply(craps::PRESS).unwrap();
    let won = games::LEAST_BET + games::LEAST_BET * 7 / 6;
    assert_eq!(t.lamps[0].stake, won - won % games::QUANTUM);
    assert_eq!(t.lamps[0].banked, won % games::QUANTUM);
}

#[test]
fn a_press_is_gone_after_the_next_roll() {
    let kind = k::PRESSING + 2;
    let two = [
        Bet { kind, amount: P },
        Bet {
            kind: k::NO,
            amount: P,
        },
    ];
    let mut t = Table::new(&two).unwrap();
    t.apply(byte_of(6)).unwrap();
    assert!(t.allows(craps::PRESS).is_ok());
    t.apply(byte_of(5)).unwrap();
    assert_eq!(t.allows(craps::PRESS), Err("house/not-now"));
    assert_eq!(t.lamps[0].back, P + P * 7 / 6, "it is paid as it won");
}

#[test]
fn yes_pressing_earns_edge_at_its_exact_expected_cost_however_it_is_pressed() {
    let press_all: Policy = &|t| {
        (0..t.lamps.len() as u8)
            .find(|i| t.allows(craps::PRESS + i).is_ok())
            .map(|i| craps::PRESS + i)
    };
    // Press once, then take it down after one more roll.
    let press_then_take: Policy = &|t| {
        let l = &t.lamps[0];
        if l.presses == 0 && t.allows(craps::PRESS).is_ok() {
            Some(craps::PRESS)
        } else if l.presses == 1 && l.rolls >= 2 && t.allows(TAKE).is_ok() {
            Some(TAKE)
        } else {
            None
        }
    };
    for (kind, t) in pressing() {
        let book = [Bet { kind, amount: P }];
        let never: Policy = &|_| None;
        for (name, p) in [
            ("never pressed", never),
            ("pressed every time", press_all),
            ("pressed once, then taken down", press_then_take),
        ] {
            let (charged, lost) = expect(&book, p);
            assert_eq!(
                charged, lost,
                "YES {t} PRESSING {name}: EDGE is the expected loss"
            );
            assert!(
                charged >= int(P) * life(Ridge::Press(t)),
                "{name}: pressing puts more up"
            );
        }
        let (charged, _) = expect(&book, &|_| None);
        assert_eq!(
            charged,
            int(P) * life(Ridge::Press(t)),
            "never pressed: its par row"
        );
        // Beside other bets, pressed every time, with odds.
        let mixed = [
            Bet { kind, amount: P },
            Bet {
                kind: k::PASS,
                amount: P,
            },
            Bet {
                kind: k::HARD + 1,
                amount: P,
            },
        ];
        let all: Policy = &|t| {
            (0..t.lamps.len() as u8).find_map(|i| {
                [craps::PRESS + i, ODDS + i]
                    .into_iter()
                    .find(|c| t.allows(*c).is_ok())
            })
        };
        let (charged, lost) = expect(&mixed, all);
        assert_eq!(charged, lost, "YES {t} PRESSING in a mixed book");
    }
}

/// The table of a book that joined a hand after `rolls` (totals), or why it may not.
fn joined(bets: &[Bet], rolls: &[u8]) -> Result<Table, &'static str> {
    let events: Vec<u8> = rolls.iter().map(|t| byte_of(*t)).collect();
    let shown = game().join(bets, &events)?;
    assert_eq!(shown.first(), Some(&craps::JOIN));
    assert_eq!(shown.last(), Some(&craps::JOIN));
    Ok(craps::replay(bets, &shown).expect("a joined book replays"))
}

#[test]
fn a_book_that_joins_a_hand_earns_edge_at_its_exact_cost_from_any_puck() {
    // A come-out to join on (the puck off), and each point to join on.
    let mut hands: Vec<Vec<u8>> = vec![vec![4, 4], vec![2], vec![7]];
    hands.extend(craps::POINTS.iter().map(|p| vec![*p]));
    let roll: Policy = &|_| None;
    let odds: Policy = &|t| {
        (0..t.lamps.len() as u8)
            .find(|i| t.allows(ODDS + i).is_ok())
            .map(|i| ODDS + i)
    };
    for rolls in &hands {
        let puck = craps::story(&craps::rolls_of(
            &rolls.iter().map(|t| byte_of(*t)).collect::<Vec<_>>(),
        ))
        .puck;
        for kind in game().catalogue().into_iter().map(|e| e.kind) {
            let b = craps::bet_of(kind).unwrap();
            let bets = [Bet { kind, amount: S }];
            let t = match joined(&bets, rolls) {
                Err(why) => {
                    if b.bonus() {
                        assert_eq!(
                            why, "house/bonus-locked",
                            "{kind}: bonus bets only before the first roll"
                        );
                    } else {
                        assert!(
                            puck.is_some() && matches!(b, Ridge::Engine(E::Pass | E::DontPass)),
                            "{kind} after {rolls:?}: refused {why}"
                        );
                        assert_eq!(why, "house/not-now");
                    }
                    continue;
                }
                Ok(t) => t,
            };
            assert!(!b.bonus());
            assert_eq!(t.puck, puck, "the hand's puck");
            assert_eq!(t.joined, Some(rolls.len()));
            assert!(
                t.charges.is_empty() && t.lamps[0].rolls == 0,
                "nothing worked yet"
            );
            let (charged, lost) = expect_from(&t, &bets, roll);
            assert_eq!(
                lost,
                int(S) * life(b),
                "{kind} joined after {rolls:?}: its par row"
            );
            assert_eq!(
                charged, lost,
                "{kind} joined after {rolls:?}: EDGE is its cost"
            );
            let (charged, lost) = expect_from(&t, &bets, odds);
            assert_eq!(charged, lost, "{kind} joined after {rolls:?}, with odds");
        }
    }
    // A Pass Line and a Don't Pass join on a come-out, never on a point.
    for kind in [k::PASS, k::DONT_PASS] {
        let bets = [Bet { kind, amount: S }];
        assert!(joined(&bets, &[6, 6]).is_ok());
        assert_eq!(joined(&bets, &[6]).err(), Some("house/not-now"));
    }
    // No book joins before a hand's first roll, or after its seven-out.
    let field = [Bet {
        kind: k::FIELD,
        amount: S,
    }];
    assert_eq!(game().join(&field, &[]).err(), Some("house/not-now"));
    assert_eq!(joined(&field, &[6, 7]).err(), Some("house/hand-over"));
    assert!(
        joined(&field, &[7]).is_ok(),
        "a come-out 7 does not end the hand"
    );
    // A mixed book joined on a point, with odds and take-downs.
    let mixed = [
        Bet {
            kind: k::COME,
            amount: S,
        },
        Bet {
            kind: k::DONT_COME,
            amount: S,
        },
        Bet {
            kind: k::YES + 1,
            amount: S,
        },
        Bet {
            kind: k::NO + 4,
            amount: S,
        },
        Bet {
            kind: k::FIELD,
            amount: S,
        },
        Bet {
            kind: k::HARD + 2,
            amount: S,
        },
        Bet {
            kind: k::PRESSING + 3,
            amount: P,
        },
    ];
    let t = joined(&mixed, &[9]).unwrap();
    let busy: Policy = &|t| {
        (0..t.lamps.len() as u8).find_map(|i| {
            let l = &t.lamps[i as usize];
            [ODDS + i, craps::PRESS + i]
                .into_iter()
                .chain((l.rolls >= 2).then_some(TAKE + i))
                .find(|c| t.allows(*c).is_ok())
        })
    };
    let (charged, lost) = expect_from(&t, &mixed, busy);
    assert_eq!(charged, lost, "a mixed book joined on a point");
}

#[test]
fn a_joined_come_waits_for_the_next_roll_and_a_joined_record_replays() {
    let bets = [
        Bet {
            kind: k::COME,
            amount: S,
        },
        Bet {
            kind: k::YES + 2,
            amount: S,
        },
    ];
    let mut t = joined(&bets, &[5]).unwrap();
    assert_eq!(t.lamps[0].fate, Fate::Waiting);
    assert_eq!(t.allows(ODDS), Err("house/not-now"));
    // A 6: the Come travels to 6 and the YES 6 wins.
    t.apply(byte_of(6)).unwrap();
    assert_eq!(t.lamps[0].point, Some(6));
    assert_eq!(t.lamps[1].fate, Fate::Won);
    assert_eq!(t.allows(ODDS), Ok(S));
    t.apply(ODDS).unwrap();
    // The puck is the hand's: still on at 5.
    assert_eq!(t.puck, Some(5));
    t.apply(byte_of(7)).unwrap();
    assert!(t.done());
    let mut outcome = t.events.clone();
    outcome.push(SETTLE);
    assert_eq!(game().settle(&bets, &outcome), t.returns());
    assert_eq!(t.returns().unwrap(), vec![0, S + S * 7 / 6]);
    // The story is the whole hand's: the 5 before the book joined, then its own rolls.
    let s = t.story();
    assert_eq!(s.rolls.len(), 3);
    assert_eq!(s.set, vec![0]);
    assert!(s.seven_out);
    // Before the closing JOIN the book is not on the table: no choice is taken.
    let pending = craps::replay(&bets, &[craps::JOIN, byte_of(5)]).unwrap();
    assert!(pending.before && !pending.done());
    assert_eq!(pending.allows(ROLL), Err("house/not-now"));
    // JOIN only opens and closes the hand's rolls.
    assert!(craps::replay(&bets, &[byte_of(5), craps::JOIN]).is_none());
    assert!(craps::replay(&bets, &[craps::JOIN, craps::JOIN]).is_none());
}

#[test]
fn the_hands_story_is_what_beacons_and_cairn_count_on_every_path() {
    // Every run of six totals (the story depends on totals alone), each total as its dice:
    // BEACONS' beacons are the story's points made, CAIRN's stones its Pass Line wins, the
    // totals its histogram, and the point and the roll that set it the puck's.
    let book = [
        Bet {
            kind: k::BEACONS,
            amount: S,
        },
        Bet {
            kind: k::CAIRN,
            amount: S,
        },
    ];
    let totals: Vec<u8> = (2..=12).collect();
    let mut checked = 0u64;
    let mut stack: Vec<Vec<u8>> = vec![Vec::new()];
    while let Some(run) = stack.pop() {
        let events: Vec<u8> = run.iter().map(|t| byte_of(*t)).collect();
        let t = craps::replay(&book, &events).expect("a hand of totals replays");
        let s = t.story();
        assert_eq!(s, craps::story(&craps::rolls_of(&events)));
        let mut counts = [0u32; 13];
        for x in &run {
            counts[usize::from(*x)] += 1;
        }
        assert_eq!(s.totals, counts);
        assert_eq!(s.puck, t.puck);
        if t.lamps[0].fate == Fate::Up {
            assert_eq!(s.points_made, t.lamps[0].marks, "{run:?}: beacons");
        }
        if t.lamps[1].fate == Fate::Up {
            assert_eq!(s.pass_wins, u32::from(t.lamps[1].stones), "{run:?}: stones");
        }
        // The point now was set by the last roll that set one, and nothing since made it.
        match s.point_at {
            Some(i) => {
                assert_eq!(s.set.last(), Some(&i));
                assert_eq!(Some(run[i]), s.puck);
            }
            None => assert!(s.puck.is_none()),
        }
        // Each point made is a Pass Line win; the rest are come-out 7s and 11s.
        let naturals = s
            .rolls
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let before = craps::story(&s.rolls[..*i]).puck;
                let x = s.rolls[*i][0] + s.rolls[*i][1];
                before.is_none() && (x == 7 || x == 11)
            })
            .count();
        assert_eq!(s.pass_wins as usize, s.made.len() + naturals);
        checked += 1;
        if run.len() < 6 && !s.seven_out {
            for x in &totals {
                let mut next = run.clone();
                next.push(*x);
                stack.push(next);
            }
        }
        // The hand is over at its seven-out, and the bonus bets with it.
        if s.seven_out {
            assert!(
                t.done(),
                "{run:?}: every bonus bet is decided at the seven-out"
            );
            assert!(game().hand_over(&events));
        } else {
            assert!(!game().hand_over(&events));
        }
    }
    assert!(checked > 1_000_000, "{checked} runs");
}

#[test]
fn a_hands_roll_is_the_draw_each_of_its_rounds_makes() {
    // The hand draws its event under its number at its event count; the book that opened it
    // draws its come-out under its own number at step 0: the same draw.
    let book = [Bet {
        kind: k::PASS,
        amount: S,
    }];
    for r in 0..200u64 {
        let seed = mine_core::keccak256(&r.to_be_bytes());
        let e = game()
            .hand_event(ROLL, &mut Draws::new(seed, r, 0))
            .unwrap();
        let Step::Open { shown, .. } = game().open(&book, &mut Draws::new(seed, r, 0)).unwrap()
        else {
            panic!("a come-out with a Pass Line up goes on or settles later");
        };
        assert_eq!(shown, vec![e]);
        assert!(game().hand_choice(ROLL));
        assert!(!game().hand_choice(ODDS));
    }
}

#[test]
fn the_sheets_press_reservations_are_the_chains() {
    let text = sheet_text();
    let rows: Vec<(Vec<u64>, Q)> = between(&text, "ridge-press")
        .lines()
        .filter(|l| l.starts_with("| YES"))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            (
                c[2].split(',').map(|x| x.trim().parse().unwrap()).collect(),
                qs(c[4]),
            )
        })
        .collect();
    let mut kinds: Vec<u64> = rows.iter().flat_map(|r| r.0.clone()).collect();
    kinds.sort();
    assert_eq!(kinds, (k::PRESSING..k::END).collect::<Vec<_>>());
    for (kinds, per_unit) in rows {
        for kind in kinds {
            let Some(Ridge::Press(t)) = craps::bet_of(kind) else {
                panic!("{kind} is a YES PRESSING");
            };
            assert_eq!(
                int(craps::press_chain(t, P).unwrap()),
                int(P) * &per_unit,
                "{kind}"
            );
            let w = game().worst(&[Bet { kind, amount: P }]).unwrap();
            assert_eq!(int(w.max_profit), int(P) * &per_unit);
        }
    }
}

#[test]
fn a_yes_pressings_catalogue_pays_covers_its_presses_at_every_stake() {
    // `pays` is what a unit can win at most, rounded up: the largest stake is the headroom over
    // it, so no legal stake may reserve more per unit.
    let cat = game().catalogue();
    for (kind, t) in pressing() {
        let e = cat.iter().find(|e| e.kind == kind).unwrap();
        let exact = craps::press_chain(t, P).unwrap();
        assert_eq!(e.pays, exact.div_ceil(P), "{kind}: its chain, rounded up");
        let mut stake = games::LEAST_BET;
        while stake <= 1_000 * mine_kernel::MINE {
            let w = game()
                .worst(&[Bet {
                    kind,
                    amount: stake,
                }])
                .unwrap();
            assert!(
                w.max_profit <= e.pays * stake,
                "{kind} at {stake}: {} over {} per unit",
                w.max_profit,
                e.pays
            );
            stake = stake * 7 / 3 / games::QUANTUM * games::QUANTUM + games::QUANTUM;
        }
    }
    // Every other bet's `pays` is what it was: its best win and odds, rounded up.
    for e in cat
        .iter()
        .filter(|e| !matches!(craps::bet_of(e.kind), Some(Ridge::Press(_))))
    {
        let b = craps::bet_of(e.kind).unwrap();
        assert_eq!(
            e.pays,
            craps::best_win(b, 1_000_000).unwrap().div_ceil(1_000_000),
            "{}",
            e.kind
        );
    }
}
