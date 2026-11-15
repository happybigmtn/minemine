//! Spire's par sheet (`docs/build/par/spire.md`) against the chain: every row's count, payout and
//! exact expected cost equal the catalogue of game 100, and each is proved by enumeration over the
//! 38 pockets through the rules module itself.

use mine_house::games::{self, Bet, ROULETTE};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug)]
struct Row {
    wager: String,
    count: usize,
    pockets: u128,
    pays: u128,
    ret: (u128, u128),
    c: (u128, u128),
}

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

fn sheet() -> Vec<Row> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/build/par/spire.md");
    let text = std::fs::read_to_string(&path).expect("docs/build/par/spire.md");
    let body = text
        .split("<!-- par:spire:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- par:spire:end -->")
        .next()
        .unwrap();
    body.lines()
        .filter(|l| l.starts_with('|') && l.contains("american-roulette."))
        .map(|l| {
            let c: Vec<&str> = l.split('|').map(str::trim).collect();
            Row {
                wager: c[2].to_string(),
                count: c[3].parse().unwrap(),
                pockets: c[4].parse().unwrap(),
                pays: c[5].trim_end_matches(":1").parse().unwrap(),
                ret: frac(c[7]),
                c: frac(c[8]),
            }
        })
        .collect()
}

#[test]
fn the_par_sheet_is_the_chains_catalogue_and_its_enumeration() {
    let rows = sheet();
    assert_eq!(rows.len(), 10, "ten rows");
    assert_eq!(rows.iter().map(|r| r.count).sum::<usize>(), 159);
    let game = games::game(ROULETTE).expect("Roulette is in the registry");
    let cat = game.catalogue();
    assert_eq!(cat.len(), 159);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for e in &cat {
        let row = rows
            .iter()
            .find(|r| r.wager == e.wager)
            .unwrap_or_else(|| panic!("{} has no row", e.wager));
        *seen.entry(e.wager.to_string()).or_default() += 1;
        // The catalogue's figures are the row's.
        assert_eq!(e.pays, row.pays, "{}", e.label);
        assert_eq!(
            (e.edge.num, e.edge.den),
            reduced(row.c.0, row.c.1),
            "{}",
            e.label
        );
        // Enumeration: settle one unit on each of the 38 pockets through the rules module.
        let unit = 1_000_000u128;
        let mut wins = 0u128;
        let mut back = 0u128;
        for p in 0u8..38 {
            let r = game
                .settle(
                    &[Bet {
                        kind: e.kind,
                        amount: unit,
                    }],
                    &[p],
                )
                .expect("settles")[0];
            if r > 0 {
                wins += 1;
                assert_eq!(r, unit * (row.pays + 1), "{} on pocket {p}", e.label);
            }
            back += r;
        }
        assert_eq!(wins, row.pockets, "{}: pockets", e.label);
        // Return per unit k(b+1)/38, and C = 1 - that, exactly.
        assert_eq!(
            reduced(back / unit, 38),
            reduced(row.ret.0, row.ret.1),
            "{}: return",
            e.label
        );
        assert_eq!(
            reduced(38 - back / unit, 38),
            reduced(row.c.0, row.c.1),
            "{}: C by enumeration",
            e.label
        );
        // And the closed form.
        assert_eq!(
            38 - row.pockets * (row.pays + 1),
            row.c.0 * 38 / row.c.1,
            "{}: C by the closed form",
            e.label
        );
    }
    for r in &rows {
        assert_eq!(
            seen.get(&r.wager).copied().unwrap_or(0),
            r.count,
            "{}: count",
            r.wager
        );
    }
    // Every bet on the American wheel is above 5% of its stake, as the sheet says: 1/19 on all but
    // the five-number bet, 3/38 on it.
    assert!(cat.iter().all(|e| e.edge.num * 20 > e.edge.den));
    let five: Vec<_> = cat
        .iter()
        .filter(|e| (e.edge.num, e.edge.den) == (3, 38))
        .map(|e| e.label.clone())
        .collect();
    assert_eq!(five, vec!["Five 0/00/1/2/3".to_string()]);
    assert!(cat
        .iter()
        .filter(|e| e.label != five[0])
        .all(|e| (e.edge.num, e.edge.den) == (1, 19)));
}
