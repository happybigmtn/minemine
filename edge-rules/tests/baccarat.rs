//! Baccarat's rules and laws: the third-card rule as the engine states it, every law equal to the
//! engine's `wager-params-v2.json` row, and both equal to an exact enumeration of the deal from a
//! fresh 8-deck shoe under the vendored settlement.

use mine_edge_rules::baccarat::{self, banker_draw, deal, score, Bet, Card, Hand, Winner, LAWS};
use serde_json::Value;

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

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

fn c(rank: u8) -> Card {
    Card { rank, suit: 0 }
}

fn dealt(ranks: &[u8]) -> Hand {
    deal(&mut ranks.iter().map(|&r| c(r))).unwrap()
}

#[test]
fn the_third_card_rule_is_the_engines() {
    // A natural on either side: nobody draws.
    let h = dealt(&[4, 2, 4, 3, 9, 9]);
    assert!(h.natural && h.player.len() == 2 && h.banker.len() == 2);
    assert_eq!(h.winner, Winner::Player);
    // Player stands on 6 or 7; Banker then draws on 0 to 5.
    let h = dealt(&[3, 2, 4, 3, 9]);
    assert_eq!((h.player.len(), h.banker.len()), (2, 3));
    assert_eq!(score(&h.banker), 4);
    // Player draws on 0 to 5. Banker on 3 does not draw against an 8.
    let h = dealt(&[2, 1, 1, 2, 8, 5]);
    assert_eq!((h.player.len(), h.banker.len()), (3, 2));
    // Banker on 6 draws against a 6 or a 7 only.
    assert!(banker_draw(6, Some(6)) && banker_draw(6, Some(7)) && !banker_draw(6, Some(5)));
    assert!(banker_draw(4, Some(2)) && !banker_draw(4, Some(1)) && !banker_draw(4, Some(8)));
    assert!(banker_draw(5, Some(4)) && !banker_draw(5, Some(3)));
    assert!(banker_draw(2, Some(9)) && !banker_draw(7, None) && banker_draw(5, None));
    // Faces count nothing: K + Q is 0.
    assert_eq!(score(&[c(13), c(12)]), 0);
    assert_eq!(score(&[c(9), c(9)]), 8);
}

#[test]
fn settlement_is_the_engines_arithmetic() {
    let banker = dealt(&[13, 9, 13, 10]);
    assert_eq!(banker.winner, Winner::Banker);
    assert_eq!(baccarat::settlement(Bet::Banker, 100, &banker), 195);
    assert_eq!(baccarat::settlement(Bet::Player, 100, &banker), 0);
    assert_eq!(baccarat::settlement(Bet::PlayerPair, 100, &banker), 1_200);
    assert_eq!(baccarat::settlement(Bet::BankerPair, 100, &banker), 0);
    // A stake whose 95% is not whole is rounded down: 1 unit on Banker returns 1.
    assert_eq!(baccarat::settlement(Bet::Banker, 1, &banker), 1);
    let tie = dealt(&[4, 3, 3, 4]);
    assert_eq!(tie.winner, Winner::Tie);
    assert_eq!(baccarat::settlement(Bet::Tie, 100, &tie), 900);
    assert_eq!(baccarat::settlement(Bet::Player, 100, &tie), 100);
    assert_eq!(baccarat::settlement(Bet::Banker, 100, &tie), 100);
}

fn rows() -> Vec<Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/vendor/wager-params-v2.baccarat.json"
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["wagers"].as_array().unwrap().clone()
}

#[test]
fn every_law_is_the_engines_row() {
    let rows = rows();
    assert_eq!(rows.len(), LAWS.len());
    for row in &rows {
        let id = row["wager_id"].as_str().unwrap();
        let l = baccarat::law(id).unwrap();
        assert_eq!(
            (l.edge.num as i128, l.edge.den),
            parse(row["edge_exact"].as_str().unwrap()),
            "{id}"
        );
        // Banker's best profit is 0.95 of a unit; the law keeps the whole unit above it.
        assert_eq!(
            l.max_profit,
            row["max_profit_multiple"].as_f64().unwrap().ceil() as u128,
            "{id}"
        );
        let dist: Vec<_> = row["outcome_distribution_exact"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (parse(p[0].as_str().unwrap()), parse(p[1].as_str().unwrap())))
            .collect();
        let ours: Vec<_> = l
            .outcomes
            .iter()
            .map(|(p, n)| ((p.num as i128, p.den), (n.num, n.den)))
            .collect();
        assert_eq!(ours, dist, "{id}");
    }
}

/// Every ordered run of six ranks from a fresh 8-deck shoe (32 of each rank), with its weight:
/// the number of ordered six-card sequences of the 416 positions that show those ranks. A hand
/// uses four to six of them; summing over all six makes every hand's weight exact.
fn each_run(mut f: impl FnMut(&Hand, u128)) -> u128 {
    let mut left = [32u128; 13];
    let mut total = 0u128;
    let mut ranks = [0u8; 6];
    fn walk(
        k: usize,
        w: u128,
        left: &mut [u128; 13],
        ranks: &mut [u8; 6],
        total: &mut u128,
        f: &mut dyn FnMut(&Hand, u128),
    ) {
        if k == 6 {
            let h = deal(&mut ranks.iter().map(|&r| Card { rank: r, suit: 0 })).unwrap();
            f(&h, w);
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
    walk(0, 1, &mut left, &mut ranks, &mut total, &mut f);
    total
}

#[test]
fn every_c_is_the_enumerated_edge_on_a_fresh_shoe() {
    // A stake of 20 makes Banker's 19:20 whole.
    let mut gross = [0u128; 5];
    let mut winners = [0u128; 3];
    let total = each_run(|h, w| {
        for (i, b) in Bet::ALL.iter().enumerate() {
            gross[i] += w * baccarat::settlement(*b, 20, h);
        }
        winners[match h.winner {
            Winner::Player => 0,
            Winner::Tie => 1,
            Winner::Banker => 2,
        }] += w;
    });
    assert_eq!(total, 416 * 415 * 414 * 413 * 412 * 411);
    for (i, b) in Bet::ALL.iter().enumerate() {
        let l = baccarat::law(b.wager()).unwrap();
        let cases = total * 20;
        let edge = frac(cases as i128 - gross[i] as i128, cases);
        assert_eq!(edge, (l.edge.num as i128, l.edge.den), "{b:?}");
    }
    // The three winners' chances are the Player row's.
    let player = baccarat::law("baccarat.player").unwrap();
    let p = |x: u128| frac(x as i128, total);
    assert_eq!(
        p(winners[0]),
        (
            player.outcomes[2].0.num as i128,
            player.outcomes[2].0.den
        )
    );
    assert_eq!(
        p(winners[1]),
        (
            player.outcomes[1].0.num as i128,
            player.outcomes[1].0.den
        )
    );
    assert_eq!(
        p(winners[2]),
        (
            player.outcomes[0].0.num as i128,
            player.outcomes[0].0.den
        )
    );
}
