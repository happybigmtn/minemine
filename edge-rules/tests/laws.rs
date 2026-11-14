//! Each wager's C equals its par sheet exactly: the vendored laws equal the engine's
//! `wager-params-v2.json` rows, and both equal an exact enumeration of the draw under the
//! vendored settlement (`docs/build/CASINO-SPEC.md`, "Testing Decisions").

use mine_edge_rules::american_roulette::{Bet as RBet, Pocket, Round as RRound};
use mine_edge_rules::dragon_tiger::{self, Bet as DBet, Card, Round as DRound};
use mine_edge_rules::law::{self, Frac, LAWS};
use serde_json::Value;

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A reduced signed fraction.
fn frac(num: i128, den: u128) -> (i128, u128) {
    let g = gcd(num.unsigned_abs(), den).max(1);
    (num / g as i128, den / g)
}

fn parse(s: &str) -> (i128, u128) {
    match s.split_once('/') {
        Some((a, b)) => frac(a.parse().unwrap(), b.parse().unwrap()),
        None => frac(s.parse().unwrap(), 1),
    }
}

fn rows() -> Vec<Value> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/wager-params-v2.subset.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["wagers"].as_array().unwrap().clone()
}

#[test]
fn every_law_is_the_engines_row() {
    let rows = rows();
    assert_eq!(rows.len(), LAWS.len(), "one law per row of the two games");
    for row in &rows {
        let id = row["wager_id"].as_str().unwrap();
        let l = law::law(id).unwrap_or_else(|| panic!("{id} has a law"));
        assert_eq!(
            (l.edge.num as i128, l.edge.den),
            parse(row["edge_exact"].as_str().unwrap()),
            "{id}: edge"
        );
        assert_eq!(
            l.max_profit as f64,
            row["max_profit_multiple"].as_f64().unwrap(),
            "{id}: max profit"
        );
        let dist: Vec<((i128, u128), (i128, u128))> = row["outcome_distribution_exact"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    parse(p[0].as_str().unwrap()),
                    parse(p[1].as_str().unwrap()),
                )
            })
            .collect();
        let ours: Vec<((i128, u128), (i128, u128))> = l
            .outcomes
            .iter()
            .map(|(p, n)| ((p.num as i128, p.den), (n.num, n.den)))
            .collect();
        assert_eq!(ours, dist, "{id}: outcome distribution");
        // The edge is minus the mean net, exactly.
        let mut mean = (0i128, 1u128);
        for ((pn, pd), (nn, nd)) in &dist {
            let (a, b) = (pn * nn, pd * nd);
            mean = frac(mean.0 * b as i128 + a * mean.1 as i128, mean.1 * b);
        }
        assert_eq!(frac(-mean.0, mean.1), (l.edge.num as i128, l.edge.den), "{id}");
    }
}

fn edge_of_mean_return(total: u128, cases: u128) -> Frac {
    // edge = 1 - total / cases
    let (n, d) = frac(cases as i128 - total as i128, cases);
    Frac { num: n as u128, den: d }
}

#[test]
fn roulette_c_is_the_enumerated_edge_for_every_target() {
    let roster = RBet::roster();
    assert_eq!(roster.len(), 159, "the par sheet's 159 instances");
    for bet in roster {
        let mut total = 0u128;
        let mut top = 0u128;
        for i in 0..38 {
            let m = u128::from(
                RRound {
                    number: Pocket::from_index(i),
                }
                .return_multiple(bet),
            );
            total += m;
            top = top.max(m.saturating_sub(1));
        }
        let l = law::law(law::roulette_wager(bet)).unwrap();
        assert_eq!(edge_of_mean_return(total, 38), l.edge, "{bet:?}");
        assert_eq!(top, l.max_profit, "{bet:?}");
        assert_eq!(u128::from(bet.profit_ratio()), l.max_profit, "{bet:?}");
    }
}

#[test]
fn dragon_tiger_c_is_the_enumerated_edge_on_a_fresh_shoe() {
    // Every ordered pair of two cards from a fresh 8-deck shoe: 416 x 415 deals, each equally
    // likely. A stake of 2 makes the half back on a tie whole.
    let shoe: Vec<Card> = (0..416u32)
        .map(|x| Card {
            rank: (x % 13) as u8 + 1,
            suit: ((x / 13) % 4) as u8,
        })
        .collect();
    for bet in DBet::ALL {
        let mut total = 0u128;
        let mut cases = 0u128;
        for (i, &dragon) in shoe.iter().enumerate() {
            for (j, &tiger) in shoe.iter().enumerate() {
                if i == j {
                    continue;
                }
                total += dragon_tiger::settlement(bet, 2, DRound { dragon, tiger }).gross;
                cases += 2;
            }
        }
        let l = law::law(law::dragon_tiger_wager(bet)).unwrap();
        assert_eq!(edge_of_mean_return(total, cases), l.edge, "{bet:?}");
        assert_eq!(bet.win_multiple() - 1, l.max_profit, "{bet:?}");
    }
}
