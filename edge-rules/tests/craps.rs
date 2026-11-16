//! Craps, the vendored rules: every recorded fixture of the engine replays exactly (the dice given,
//! every roll's net, return, point and survivors), and every law equals the engine's par row and an
//! exact computation over the dice (`docs/build/CASINO-SPEC.md`, "Testing Decisions").

use mine_edge_rules::craps::{self, Bet, Kind, Wager, LAWS, POINTS};
use serde_json::Value;
use std::path::PathBuf;

fn fixtures() -> Vec<(String, Value)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/fixtures/craps");
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir)
        .expect("the fixtures directory")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&text).unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn bet(id: &str) -> Bet {
    Bet::from_target(id).unwrap_or_else(|| panic!("unknown target {id}"))
}

fn point(v: &Value) -> Option<u8> {
    v.as_u64().map(|p| p as u8)
}

fn cents(v: &Value) -> u128 {
    v.as_u64().unwrap() as u128
}

/// The survivors as `(target, stake, odds, own point)`, sorted.
type Row = (String, u128, u128, Option<u8>);

fn rows(ws: &[Wager]) -> Vec<Row> {
    let mut r: Vec<Row> = ws
        .iter()
        .map(|w| (w.bet.target_id(), w.stake, w.odds, w.point))
        .collect();
    r.sort();
    r
}

#[test]
fn every_engine_fixture_replays_exactly() {
    let all = fixtures();
    assert_eq!(all.len(), 12, "the engine's twelve craps fixtures");
    let mut rounds = 0;
    for (name, fx) in &all {
        let mut list = vec![fx.clone()];
        list.extend(
            fx["subsequent_rounds"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        for r in &list {
            let id = format!("{name} / {}", r["fixture_id"].as_str().unwrap_or("?"));
            let mut ws: Vec<Wager> = Vec::new();
            for c in r["initial_contracts"].as_array().into_iter().flatten() {
                ws.push(Wager {
                    bet: bet(c["target_id"].as_str().unwrap()),
                    stake: cents(&c["stake_cents"]),
                    odds: cents(&c["odds_cents"]),
                    point: point(&c["own_point"]),
                });
            }
            for b in r["initial_board_bets"].as_array().into_iter().flatten() {
                ws.push(Wager {
                    bet: bet(b["target_id"].as_str().unwrap()),
                    stake: cents(&b["stake_cents"]),
                    odds: 0,
                    point: None,
                });
            }
            let mut new = Vec::new();
            if r["bet"].is_object() {
                new.push(r["bet"].clone());
            }
            new.extend(r["additional_bets"].as_array().cloned().unwrap_or_default());
            for b in &new {
                let bt = bet(b["target_id"].as_str().unwrap());
                // The engine adds a stake to a spot already up without a point.
                if let Some(w) = ws.iter_mut().find(|w| w.bet == bt && w.point.is_none()) {
                    w.stake += cents(&b["stake_cents"]);
                } else {
                    ws.push(Wager {
                        bet: bt,
                        stake: cents(&b["stake_cents"]),
                        odds: 0,
                        point: None,
                    });
                }
            }
            for e in r["odds_edits"].as_array().into_iter().flatten() {
                let bt = bet(e["parent_target_id"].as_str().unwrap());
                let p = point(&e["parent_own_point"]);
                let w = ws
                    .iter_mut()
                    .find(|w| w.bet == bt && w.point == p)
                    .unwrap_or_else(|| panic!("{id}: odds parent"));
                w.odds += cents(&e["amount_cents"]);
                assert!(w.odds <= w.odds_limit(), "{id}: odds within 1x");
            }
            let table = point(&r["initial"]["point"]);
            let off_come_out = r["off_come_out"].as_bool().unwrap_or(false);
            let d = r["result"]["dice"].as_array().unwrap();
            let dice = [d[0].as_u64().unwrap() as u8, d[1].as_u64().unwrap() as u8];
            let (next, up, out) =
                craps::roll(table, &ws, dice, |_| off_come_out && table.is_none()).unwrap();
            let net: i128 = out.iter().map(|s| s.net).sum();
            let gross: u128 = out.iter().map(|s| s.gross).sum();
            assert_eq!(
                net,
                r["result"]["net_cents"].as_i64().unwrap() as i128,
                "{id}: net"
            );
            assert_eq!(
                gross,
                cents(&r["result"]["gross_return_cents"]),
                "{id}: gross"
            );
            assert_eq!(next, point(&r["settled"]["point"]), "{id}: point");
            if let Some(cs) = r["settled_contracts"].as_array() {
                let want: Vec<Row> = {
                    let mut v: Vec<Row> = cs
                        .iter()
                        .map(|c| {
                            (
                                c["target_id"].as_str().unwrap().to_string(),
                                cents(&c["stake_cents"]),
                                cents(&c["odds_cents"]),
                                point(&c["own_point"]),
                            )
                        })
                        .collect();
                    v.sort();
                    v
                };
                let lines: Vec<Wager> = up.iter().copied().filter(|w| w.bet.line()).collect();
                assert_eq!(rows(&lines), want, "{id}: contracts");
            }
            if let Some(bs) = r["settled_board_bets"].as_array() {
                let mut want: Vec<Row> = bs
                    .iter()
                    .map(|b| {
                        (
                            b["target_id"].as_str().unwrap().to_string(),
                            cents(&b["stake_cents"]),
                            0,
                            None,
                        )
                    })
                    .collect();
                want.sort();
                let board: Vec<Wager> = up.iter().copied().filter(|w| !w.bet.line()).collect();
                assert_eq!(rows(&board), want, "{id}: board");
            }
            if let Some(m) = r["component_returns_cents"].as_object() {
                for (target, v) in m {
                    // A contract's components are named with its own point, the stake's and the
                    // odds' apart: "craps.come.5" and "craps.come.odds.5".
                    let mut got = 0u128;
                    for s in &out {
                        let w = s.wager;
                        let t = w.bet.target_id();
                        let won = matches!(s.kind, Kind::Win | Kind::Push);
                        let total = r["result"]["dice"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|x| x.as_u64().unwrap() as u8)
                            .sum::<u8>();
                        let win = s.kind == Kind::Win;
                        let (n, d) = w.bet.ratio(total);
                        let stake_back = w.stake + if win { w.stake * n / d } else { 0 };
                        let odds_back = match w.point {
                            Some(p) => {
                                let (n, d) = craps::odds_ratio(p, w.bet.dark());
                                w.odds + if win { w.odds * n / d } else { 0 }
                            }
                            None => w.odds,
                        };
                        if !won {
                            continue;
                        }
                        if t == *target || w.point.is_some_and(|p| format!("{t}.{p}") == *target) {
                            got += if w.odds == 0 { s.gross } else { stake_back };
                        }
                        if w.point
                            .is_some_and(|p| format!("{}.odds.{p}", t) == *target)
                        {
                            got += odds_back;
                        }
                    }
                    assert_eq!(got, cents(v), "{id}: {target}");
                }
            }
            if let Some(ls) = r["losing_targets"].as_array() {
                for t in ls {
                    let t = t.as_str().unwrap();
                    assert!(
                        out.iter()
                            .any(|s| s.wager.bet.target_id() == t && s.kind == Kind::Loss),
                        "{id}: {t} lost"
                    );
                }
            }
            rounds += 1;
        }
    }
    assert_eq!(rounds, 26, "every round of the twelve fixtures");
}

// ---- exact laws -----------------------------------------------------------------------------------

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Q(i128, i128);
impl Q {
    fn new(n: i128, d: i128) -> Q {
        let g = gcd(n, d).max(1);
        let s = if d < 0 { -1 } else { 1 };
        Q(s * n / g, s * d / g)
    }
    fn add(self, o: Q) -> Q {
        Q::new(self.0 * o.1 + o.0 * self.1, self.1 * o.1)
    }
    fn mul(self, o: Q) -> Q {
        Q::new(self.0 * o.0, self.1 * o.1)
    }
}

fn parse(s: &str) -> Q {
    match s.split_once('/') {
        Some((a, b)) => Q::new(a.parse().unwrap(), b.parse().unwrap()),
        None => Q::new(s.parse().unwrap(), 1),
    }
}

/// The distribution of a wager's net per unit over its whole life, from a fresh placement (no
/// point; odds of 1 unit attached at its point for an odds row), computed exactly: a one-roll bet
/// over the 36 rolls; a bet that stays up as the race between its deciding rolls (a roll that
/// decides nothing is skipped, so each deciding total's chance is its ways over all deciding ways).
fn life(bet: Bet, odds_at: Option<u8>) -> Vec<(Q, Q)> {
    let mut out: Vec<(Q, Q)> = Vec::new();
    let mut push = |p: Q, net: Q| {
        if let Some(x) = out.iter_mut().find(|x| x.1 == net) {
            x.0 = x.0.add(p);
        } else {
            out.push((p, net));
        }
    };
    let unit = 9_240_000u128; // a multiple of every ratio's denominator, so every net is exact
    let per = |g: u128, staked: u128| Q::new(g as i128 - staked as i128, staked as i128);
    // Resolve a wager from `w` by racing its deciding rolls; `scale` is the chance of reaching it.
    fn race(
        w: Wager,
        scale: Q,
        unit: u128,
        push: &mut dyn FnMut(Q, Q),
        per: &dyn Fn(u128, u128) -> Q,
    ) {
        let mut ways = 0i128;
        let mut ends: Vec<([u8; 2], Kind, u128)> = Vec::new();
        for a in 1..=6u8 {
            for b in 1..=6u8 {
                let k = craps::outcome(&w, [a, b]);
                if k != Kind::Unresolved {
                    ways += 1;
                    let p = w.profit(a + b).unwrap();
                    ends.push(([a, b], k, p));
                }
            }
        }
        let staked = w.stake + w.odds;
        for (_, k, p) in ends {
            let g = match k {
                Kind::Win => staked + p,
                Kind::Push => staked,
                _ => 0,
            };
            push(scale.mul(Q::new(1, ways)), per(g, staked));
        }
        let _ = unit;
    }
    let w0 = Wager {
        bet,
        stake: unit,
        odds: 0,
        point: None,
    };
    if !bet.line() {
        if bet.multi() {
            race(w0, Q::new(1, 1), unit, &mut push, &per);
        } else {
            for a in 1..=6u8 {
                for b in 1..=6u8 {
                    let k = craps::outcome(&w0, [a, b]);
                    let g = if k == Kind::Win {
                        unit + w0.profit(a + b).unwrap()
                    } else {
                        0
                    };
                    push(Q::new(1, 36), per(g, unit));
                }
            }
        }
        return out;
    }
    if let Some(pt) = odds_at {
        // The odds alone, behind a contract on `pt`: its true-odds race.
        let dark = bet.dark();
        let (n, d) = craps::odds_ratio(pt, dark);
        let ways = 6 - (7i128 - pt as i128).abs();
        let (win, lose) = if dark { (6, ways) } else { (ways, 6) };
        push(Q::new(win, win + lose), Q::new(n as i128, d as i128));
        push(Q::new(lose, win + lose), Q::new(-1, 1));
        return out;
    }
    for a in 1..=6u8 {
        for b in 1..=6u8 {
            let k = craps::outcome(&w0, [a, b]);
            let t = a + b;
            match k {
                Kind::Travel => race(
                    Wager {
                        point: Some(t),
                        ..w0
                    },
                    Q::new(1, 36),
                    unit,
                    &mut push,
                    &per,
                ),
                Kind::Win => push(Q::new(1, 36), per(unit + w0.profit(t).unwrap(), unit)),
                Kind::Push => push(Q::new(1, 36), Q::new(0, 1)),
                _ => push(Q::new(1, 36), Q::new(-1, 1)),
            }
        }
    }
    out
}

fn bet_of_row(row: &str) -> (Bet, Option<u8>) {
    match row {
        "craps.pass_come" => (Bet::Pass, None),
        "craps.dont_pass_come" => (Bet::DontPass, None),
        "craps.field" => (Bet::Field, None),
        "craps.seven" => (Bet::Seven, None),
        "craps.any_craps" => (Bet::Craps, None),
        "craps.two_twelve" => (Bet::Two, None),
        "craps.three_eleven" => (Bet::Three, None),
        "craps.ce" => (Bet::Ce, None),
        r => {
            let (fam, n) = r.rsplit_once('.').unwrap();
            let n: u8 = n.parse().unwrap();
            match fam {
                "craps.place_win" => (Bet::Win(n), None),
                "craps.place_lose" => (Bet::Lose(n), None),
                "craps.hard" => (Bet::Hard(n), None),
                "craps.take_odds" => (Bet::Pass, Some(n)),
                "craps.lay_odds" => (Bet::DontPass, Some(n)),
                _ => panic!("{r}"),
            }
        }
    }
}

#[test]
fn every_law_is_the_engines_row_and_the_exact_computation() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/vendor/wager-params-v2.craps.json"
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let rows = v["wagers"].as_array().unwrap();
    assert_eq!(rows.len(), LAWS.len(), "one law per craps row");
    for row in rows {
        let id = row["wager_id"].as_str().unwrap();
        let l = craps::law(id).unwrap_or_else(|| panic!("{id} has a law"));
        assert_eq!(
            Q::new(l.edge.num as i128, l.edge.den as i128),
            parse(row["edge_exact"].as_str().unwrap()),
            "{id}: edge"
        );
        let ours: Vec<(Q, Q)> = l
            .outcomes
            .iter()
            .map(|(p, n)| {
                (
                    Q::new(p.num as i128, p.den as i128),
                    Q::new(n.num, n.den as i128),
                )
            })
            .collect();
        let theirs: Vec<(Q, Q)> = row["outcome_distribution_exact"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (parse(p[0].as_str().unwrap()), parse(p[1].as_str().unwrap())))
            .collect();
        assert_eq!(ours, theirs, "{id}: distribution");
        let best = ours
            .iter()
            .map(|x| x.1)
            .max_by(|a, b| (a.0 * b.1).cmp(&(b.0 * a.1)))
            .unwrap();
        assert_eq!(
            best,
            Q::new(l.max_profit.num as i128, l.max_profit.den as i128),
            "{id}: max profit"
        );
        // The computed life of the bet, under the vendored rules.
        let (b, odds) = bet_of_row(id);
        let mut got = life(b, odds);
        let mut want = ours.clone();
        let key = |x: &(Q, Q)| (x.1 .0 * 1_000_000 / x.1 .1, x.0 .0, x.0 .1);
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want, "{id}: computed from the rules");
        let mean = got.iter().fold(Q::new(0, 1), |a, (p, n)| a.add(p.mul(*n)));
        assert_eq!(
            Q::new(-mean.0, mean.1),
            Q::new(l.edge.num as i128, l.edge.den as i128),
            "{id}: edge is minus the mean"
        );
    }
    // Every catalogue bet has a row.
    for b in Bet::all() {
        assert!(craps::law(craps::law_row(b)).is_some(), "{b:?}");
    }
    for p in POINTS {
        assert!(
            craps::law(craps::odds_row(p, false)).is_some()
                && craps::law(craps::odds_row(p, true)).is_some()
        );
    }
}

#[test]
fn ridge_total_races_have_exact_laws_and_round_trip_their_targets() {
    for (bet, row) in [
        (Bet::Win(2), "ridge.yes.2"),
        (Bet::Win(12), "ridge.yes.2"),
        (Bet::Win(3), "ridge.yes.3"),
        (Bet::Win(11), "ridge.yes.3"),
        (Bet::Lose(2), "ridge.no.2"),
        (Bet::Lose(12), "ridge.no.2"),
        (Bet::Lose(3), "ridge.no.3"),
        (Bet::Lose(11), "ridge.no.3"),
    ] {
        assert_eq!(Bet::from_target(&bet.target_id()), Some(bet));
        assert_eq!(craps::law_row(bet), row);
        let law = craps::law(row).expect("the new race has a law");
        let mut got = life(bet, None);
        let mut want: Vec<(Q, Q)> = law
            .outcomes
            .iter()
            .map(|(p, n)| {
                (
                    Q::new(p.num as i128, p.den as i128),
                    Q::new(n.num, n.den as i128),
                )
            })
            .collect();
        let key = |x: &(Q, Q)| (x.1 .0 * 1_000_000 / x.1 .1, x.0 .0, x.0 .1);
        got.sort_by_key(key);
        want.sort_by_key(key);
        assert_eq!(got, want, "{bet:?}: exact settlement distribution");
        let mean = got.iter().fold(Q::new(0, 1), |a, (p, n)| a.add(p.mul(*n)));
        assert_eq!(
            Q::new(-mean.0, mean.1),
            Q::new(law.edge.num as i128, law.edge.den as i128)
        );
    }
}
