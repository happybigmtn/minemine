//! The engine seam: every vendored settlement equals the EDGE engine's recorded fixtures exactly,
//! given the same pocket or cards (`docs/build/CASINO-SPEC.md`, "Testing Decisions"; G35).

use mine_edge_rules::american_roulette::{Bet as RBet, Pocket, Round as RRound};
use mine_edge_rules::dragon_tiger::{self, Bet as DBet, Card, Round as DRound};
use serde_json::Value;
use std::path::PathBuf;

fn dir(game: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("vendor/fixtures")
        .join(game)
}

fn files(game: &str) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir(game))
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

fn pocket(v: &Value) -> Pocket {
    match v["kind"].as_str().unwrap() {
        "number" => Pocket::Number(v["value"].as_u64().unwrap() as u8),
        "double-zero" => Pocket::DoubleZero,
        k => panic!("unknown pocket {k}"),
    }
}

fn roulette_bet(v: &Value) -> RBet {
    let n = || v["value"].as_u64().unwrap() as u8;
    match v["kind"].as_str().unwrap() {
        "straight" => RBet::Straight(pocket(&v["value"])),
        "split" => {
            let a = v["value"].as_array().unwrap();
            RBet::Split([pocket(&a[0]), pocket(&a[1])])
        }
        "street" => RBet::Street(n()),
        "zero-street" => RBet::ZeroStreet(n()),
        "corner" => RBet::Corner(n()),
        "five" => RBet::Five,
        "line" => RBet::Line(n()),
        "column" => RBet::Column(n()),
        "dozen" => RBet::Dozen(n()),
        "red" => RBet::Red,
        "black" => RBet::Black,
        "even" => RBet::Even,
        "odd" => RBet::Odd,
        "low" => RBet::Low,
        "high" => RBet::High,
        k => panic!("unknown target {k}"),
    }
}

#[test]
fn roulette_settles_as_the_engine_recorded() {
    let all = files("american-roulette");
    assert_eq!(
        all.len(),
        6,
        "every recorded American Roulette fixture is here"
    );
    let mut rows = 0;
    for (name, fx) in all {
        let round = RRound {
            number: pocket(&fx["round"]["number"]),
        };
        round.validate().unwrap();
        let mut gross = 0u128;
        let mut staked = 0u128;
        for b in fx["bets"].as_array().unwrap() {
            let bet = roulette_bet(&b["bet"]);
            assert!(bet.valid(), "{name}: {bet:?} is on the layout");
            let stake = u128::from(b["stake_cents"].as_u64().unwrap());
            staked += stake;
            gross += stake * u128::from(round.return_multiple(bet));
        }
        assert_eq!(
            gross,
            u128::from(fx["gross_return_cents"].as_u64().unwrap()),
            "{name}: the book's gross"
        );
        let net = fx["net_cents"].as_i64().unwrap();
        assert_eq!(gross as i64 - staked as i64, net, "{name}: the book's net");
        if let Some(per) = fx["per_bet_returns"].as_array() {
            for (b, row) in fx["bets"].as_array().unwrap().iter().zip(per) {
                let bet = roulette_bet(&row["bet"]);
                assert_eq!(bet, roulette_bet(&b["bet"]), "{name}: rows in order");
                let stake = u128::from(b["stake_cents"].as_u64().unwrap());
                assert_eq!(
                    stake * u128::from(round.return_multiple(bet)),
                    u128::from(row["gross_cents"].as_u64().unwrap()),
                    "{name}: {bet:?}"
                );
                rows += 1;
            }
        }
    }
    assert!(rows >= 16, "per-bet receipts checked: {rows}");
}

fn card(v: &Value) -> Card {
    Card {
        rank: v["rank"].as_u64().unwrap() as u8,
        suit: v["suit"].as_u64().unwrap() as u8,
    }
}

fn dt_bet(name: &str) -> DBet {
    match name {
        "dragon" => DBet::Dragon,
        "tiger" => DBet::Tiger,
        "tie" => DBet::Tie,
        "suited_tie" => DBet::SuitedTie,
        k => panic!("unknown target {k}"),
    }
}

fn dt_round(name: &str, fx: &Value) -> usize {
    let round = DRound {
        dragon: card(&fx["round"]["dragon"]),
        tiger: card(&fx["round"]["tiger"]),
    };
    round.validate().unwrap();
    let book: Vec<(DBet, u128)> = fx["book"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (dt_bet(k), u128::from(v.as_u64().unwrap())))
        .collect();
    let outcome = format!("{:?}", round.outcome());
    assert_eq!(
        outcome,
        fx["outcome"].as_str().unwrap(),
        "{name}: the outcome"
    );
    assert_eq!(
        dragon_tiger::gross(&book, round),
        u128::from(fx["gross_cents"].as_u64().unwrap()),
        "{name}: the book's gross"
    );
    let mut rows = 0;
    if let Some(receipts) = fx["receipts"].as_array() {
        for r in receipts {
            let bet = dt_bet(r["bet"].as_str().unwrap());
            let stake = u128::from(r["stake_cents"].as_u64().unwrap());
            assert_eq!(
                dragon_tiger::settlement(bet, stake, round).gross,
                u128::from(r["gross_cents"].as_u64().unwrap()),
                "{name}: {bet:?}"
            );
            rows += 1;
        }
    }
    rows
}

#[test]
fn dragon_tiger_settles_as_the_engine_recorded() {
    let all = files("dragon-tiger");
    assert_eq!(all.len(), 4, "every recorded Dragon Tiger fixture is here");
    let (mut rounds, mut rows) = (0, 0);
    for (name, fx) in all {
        rows += dt_round(&name, &fx);
        rounds += 1;
        for follow in fx["followup_rounds"].as_array().into_iter().flatten() {
            let id = follow["fixture_id"]
                .as_str()
                .unwrap_or("followup")
                .to_string();
            rows += dt_round(&format!("{name}/{id}"), follow);
            rounds += 1;
        }
    }
    assert!(rounds >= 4 && rows >= 8, "{rounds} rounds, {rows} receipts");
}

#[test]
fn a_tie_returns_half_of_a_main_bet_and_pays_the_tie_twelve() {
    let three = |suit| Card { rank: 3, suit };
    let round = DRound {
        dragon: three(1),
        tiger: three(2),
    };
    assert_eq!(dragon_tiger::settlement(DBet::Dragon, 100, round).gross, 50);
    assert_eq!(dragon_tiger::settlement(DBet::Tiger, 100, round).gross, 50);
    assert_eq!(dragon_tiger::settlement(DBet::Tie, 100, round).gross, 1200);
    assert_eq!(
        dragon_tiger::settlement(DBet::SuitedTie, 100, round).gross,
        0
    );
}
