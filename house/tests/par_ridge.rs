//! Ridge's par sheet (`docs/build/par/ridge.md`) against the chain: every row's payout, C over its
//! life and C per working roll equal game 102's catalogue and rules, and each bet's EDGE, credited
//! roll by roll through the rules module itself, is proved equal to its exact expected cost by
//! solving the round's chain of states exactly (every roll's 36 dice, a roll that changes nothing
//! solved in closed form), also under take-downs and odds.

use mine_edge_rules::craps::Bet as E;
use mine_house::draw::Draws;
use mine_house::games::craps::{self, k, Fate, Table, ODDS, ROLL, SETTLE, TAKE};
use mine_house::games::{self, Bet, CRAPS};
use mine_house::{Game, Step};
use std::collections::BTreeMap;
use std::path::PathBuf;

// ---- exact rationals ------------------------------------------------------------------------------

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Q(i128, i128);
impl Q {
    const ZERO: Q = Q(0, 1);
    fn new(n: i128, d: i128) -> Q {
        let g = gcd(n, d);
        let s = if d < 0 { -1 } else { 1 };
        Q(s * n / g, s * d / g)
    }
    fn int(n: u128) -> Q {
        Q(n as i128, 1)
    }
    fn add(self, o: Q) -> Q {
        let g = gcd(self.1, o.1);
        Q::new(self.0 * (o.1 / g) + o.0 * (self.1 / g), self.1 / g * o.1)
    }
    fn sub(self, o: Q) -> Q {
        self.add(Q(-o.0, o.1))
    }
    fn mul(self, o: Q) -> Q {
        let g1 = gcd(self.0, o.1);
        let g2 = gcd(o.0, self.1);
        Q::new((self.0 / g1) * (o.0 / g2), (self.1 / g2) * (o.1 / g1))
    }
    fn div(self, o: Q) -> Q {
        self.mul(Q(o.1, o.0))
    }
}

fn frac(s: &str) -> Q {
    let (n, d) = s.trim().split_once('/').unwrap_or((s.trim(), "1"));
    Q::new(n.trim().parse().unwrap(), d.trim().parse().unwrap())
}

// ---- the exact solver -----------------------------------------------------------------------------

/// What the future holds from a table, in expectation: C credited, what comes back, what is added
/// to the stake by odds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct V {
    charged: Q,
    returned: Q,
    raised: Q,
}

fn key(t: &Table) -> String {
    let waiting = t.lamps.iter().any(|l| l.fate == Fate::Waiting);
    let lamps: Vec<String> = t
        .lamps
        .iter()
        .map(|l| {
            format!(
                "{:?}{:?}{}{}{}",
                l.fate,
                l.wager.point,
                l.wager.odds,
                l.rolls > 0,
                l.back
            )
        })
        .collect();
    format!(
        "{}|{:?}",
        lamps.join(","),
        if waiting { t.puck } else { None }
    )
}

fn cost(t: &Table) -> Q {
    t.charges.iter().fold(Q::ZERO, |a, c| {
        a.add(Q::int(c.amount).mul(Q::new(c.edge.num as i128, c.edge.den as i128)))
    })
}

type Policy<'a> = &'a dyn Fn(&Table) -> Option<u8>;

fn solve(t: &Table, policy: Policy, memo: &mut BTreeMap<String, V>) -> V {
    let k = key(t);
    if let Some(v) = memo.get(&k) {
        return *v;
    }
    let v = if t.done() {
        let back = t
            .returns()
            .unwrap()
            .iter()
            .fold(Q::ZERO, |a, r| a.add(Q::int(*r)));
        V {
            charged: Q::ZERO,
            returned: back,
            raised: Q::ZERO,
        }
    } else if let Some(c) = policy(t) {
        let add = t.allows(c).expect("the policy's choice is allowed");
        let mut n = t.clone();
        n.apply(c).unwrap();
        let mut v = solve(&n, policy, memo);
        v.raised = v.raised.add(Q::int(add));
        v
    } else {
        assert_eq!(t.allows(ROLL), Ok(0));
        let p = Q::new(1, 36);
        let (mut stay, mut stay_cost) = (Q::ZERO, Q::ZERO);
        let mut acc = V {
            charged: Q::ZERO,
            returned: Q::ZERO,
            raised: Q::ZERO,
        };
        for d in 0..36u8 {
            let mut n = t.clone();
            n.apply(d).unwrap();
            let c = cost(&n);
            if key(&n) == k {
                stay = stay.add(p);
                stay_cost = stay_cost.add(p.mul(c));
            } else {
                let w = solve(&n, policy, memo);
                acc.charged = acc.charged.add(p.mul(c.add(w.charged)));
                acc.returned = acc.returned.add(p.mul(w.returned));
                acc.raised = acc.raised.add(p.mul(w.raised));
            }
        }
        let keep = Q::new(1, 1).sub(stay);
        V {
            charged: acc.charged.add(stay_cost).div(keep),
            returned: acc.returned.div(keep),
            raised: acc.raised.div(keep),
        }
    };
    memo.insert(k, v);
    v
}

/// The expected C credited and the expected loss of a book under a policy, from a fresh round.
fn expect(bets: &[Bet], policy: Policy) -> (Q, Q) {
    let t = Table::new(bets).unwrap();
    let v = solve(&t, policy, &mut BTreeMap::new());
    let staked = bets
        .iter()
        .fold(Q::ZERO, |a, b| a.add(Q::int(b.amount)))
        .add(v.raised);
    (v.charged, staked.sub(v.returned))
}

/// A stake every payout divides: 1,320 units (the least common multiple of 5, 6, 8, 11 and 3).
const S: u128 = 1_320 * 1_000_000;

// ---- the sheet ------------------------------------------------------------------------------------

#[derive(Debug)]
struct Row {
    kinds: Vec<u64>,
    wager: String,
    pays: Q,
    life: Q,
    per_roll: Option<Q>,
}

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/ridge.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/ridge.md");
    let body = text
        .split("<!-- par:ridge:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:ridge:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("craps."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            let (n, d) = c[4].split_once(':').unwrap();
            Row {
                kinds: c[2].split(',').map(|x| x.trim().parse().unwrap()).collect(),
                wager: c[3].to_string(),
                pays: Q::new(n.parse().unwrap(), d.parse().unwrap()),
                life: frac(c[6]),
                per_roll: (c[7] != "none").then(|| frac(c[7])),
            }
        })
        .collect()
}

fn game() -> &'static dyn Game {
    games::game(CRAPS).expect("Ridge is in the registry")
}

#[test]
fn the_par_sheet_is_the_chains_catalogue() {
    let rows = sheet();
    let cat = game().catalogue();
    assert_eq!(cat.len() as u64, k::COUNT);
    let mut seen: Vec<u64> = rows.iter().flat_map(|r| r.kinds.clone()).collect();
    seen.sort();
    assert_eq!(
        seen,
        (0..k::COUNT).collect::<Vec<_>>(),
        "every bet has one row"
    );
    for r in &rows {
        for kind in &r.kinds {
            let e = &cat[*kind as usize];
            assert_eq!(e.kind, *kind);
            assert_eq!(e.wager, r.wager, "{kind}: par row");
            let (n, d) = e.ratio.unwrap();
            assert_eq!(Q::new(n as i128, d as i128), r.pays, "{kind}: pays");
            assert_eq!(
                Q::new(e.edge.num as i128, e.edge.den as i128),
                r.life,
                "{kind}: C over its life"
            );
            let b = craps::bet_of(*kind).unwrap();
            assert_eq!(
                craps::per_roll(b).map(|f| Q::new(f.num as i128, f.den as i128)),
                r.per_roll,
                "{kind}: C per roll"
            );
        }
    }
}

#[test]
fn every_bet_earns_edge_at_its_exact_expected_cost() {
    let roll: Policy = &|_| None;
    for kind in 0..k::COUNT {
        let b = craps::bet_of(kind).unwrap();
        let bets = [Bet { kind, amount: S }];
        let (charged, lost) = expect(&bets, roll);
        let life = craps::life(b);
        let want = Q::int(S).mul(Q::new(life.num as i128, life.den as i128));
        // A Come waits for the puck, then is a Pass Line bet: the same life.
        assert_eq!(lost, want, "{kind} {b:?}: the expected loss is the par row");
        assert_eq!(
            charged, lost,
            "{kind} {b:?}: the EDGE credited is the expected cost, exactly"
        );
        // A YES, NO or Hard way: its C per roll times its expected working rolls.
        if let Some(pr) = craps::per_roll(b) {
            let ways = |t: u8| 6 - (7i128 - t as i128).abs();
            let decide = match b {
                E::Win(t) | E::Lose(t) | E::Hard(t) => ways(t) + 6,
                _ => unreachable!(),
            };
            let rolls = Q::new(36, decide);
            assert_eq!(
                Q::new(pr.num as i128, pr.den as i128).mul(rolls),
                Q::new(life.num as i128, life.den as i128),
                "{kind}: per roll × rolls = life"
            );
        }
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
        &|t| (t.lamps[0].fate == Fate::Waiting && t.rolls.len() >= 1).then_some(TAKE);
    for kind in 0..k::COUNT {
        let bets = [Bet { kind, amount: S }];
        for (name, p) in [("take", take), ("odds", odds)] {
            let (charged, lost) = expect(&bets, p);
            assert_eq!(charged, lost, "{kind} under {name}");
        }
    }
    for kind in [k::COME, k::DONT_COME] {
        let (charged, lost) = expect(
            &[
                Bet { kind, amount: S },
                Bet {
                    kind: k::FIELD,
                    amount: S,
                },
            ],
            come_off,
        );
        assert_eq!(charged, lost, "{kind} taken down while waiting");
    }
    // A mixed book, odds on everything, and the YES and NO taken down after two rolls.
    let book = [
        Bet {
            kind: k::PASS,
            amount: S,
        },
        Bet {
            kind: k::YES + 2,
            amount: S,
        }, // YES 6
        Bet {
            kind: k::NO,
            amount: S,
        }, // NO 4
        Bet {
            kind: k::HARD + 1,
            amount: S,
        }, // Hard 6
    ];
    let mixed: Policy = &|t| {
        if let Some(i) = (0..t.lamps.len() as u8).find(|i| t.allows(ODDS + i).is_ok()) {
            return Some(ODDS + i);
        }
        (0..t.lamps.len() as u8)
            .find(|i| t.lamps[*i as usize].rolls >= 2 && t.allows(TAKE + i).is_ok())
            .map(|i| TAKE + i)
    };
    let (charged, lost) = expect(&book, mixed);
    assert_eq!(charged, lost, "a mixed book with odds and take-downs");
    let (charged, lost) = expect(&book, &|_| None);
    let want = [(k::PASS, 0), (k::YES + 2, 1), (k::NO, 2), (k::HARD + 1, 3)]
        .iter()
        .fold(Q::ZERO, |a, (kind, _)| {
            let l = craps::life(craps::bet_of(*kind).unwrap());
            a.add(Q::int(S).mul(Q::new(l.num as i128, l.den as i128)))
        });
    assert_eq!(
        (charged, lost),
        (want, want),
        "a mixed book left up: the sum of its par rows"
    );
}

#[test]
fn the_rules_module_runs_rounds_as_the_table_replays_them() {
    let g = game();
    let book = vec![
        Bet {
            kind: k::PASS,
            amount: S,
        },
        Bet {
            kind: k::COME,
            amount: S,
        },
        Bet {
            kind: k::FIELD,
            amount: S,
        },
        Bet {
            kind: k::YES + 3,
            amount: S,
        }, // YES 8
        Bet {
            kind: k::NO + 5,
            amount: S,
        }, // NO 10
        Bet {
            kind: k::HARD,
            amount: S,
        }, // Hard 4
        Bet {
            kind: k::SEVEN,
            amount: S,
        },
    ];
    let w = g.worst(&book).unwrap();
    assert_eq!(
        w.most_stake,
        9 * S,
        "seven stakes and 1x odds on the two contracts"
    );
    let mut settled = 0;
    for r in 0..400u64 {
        let seed = mine_core::keccak256(&r.to_be_bytes());
        let mut step = g.open(&book, &mut Draws::new(seed, r, 0)).unwrap();
        let mut stake = book.iter().map(|b| b.amount).sum::<u128>();
        let mut credited = 0u128;
        for s in 1..10_000u32 {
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
                    credited += charges
                        .iter()
                        .map(|c| c.amount * c.edge.num / c.edge.den)
                        .sum::<u128>();
                    // Odds when allowed, else roll; settle when all is decided.
                    let choice = if t.done() {
                        assert_eq!(g.timeout(&book, shown), mine_house::Timeout::Choose(SETTLE));
                        SETTLE
                    } else if let Some(i) =
                        (0..book.len() as u8).find(|i| t.allows(ODDS + i).is_ok())
                    {
                        ODDS + i
                    } else {
                        assert_eq!(
                            g.timeout(&book, shown),
                            mine_house::Timeout::Wait,
                            "bets up: it waits"
                        );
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
        let _ = credited;
    }
    assert_eq!(settled, 400);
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
}
