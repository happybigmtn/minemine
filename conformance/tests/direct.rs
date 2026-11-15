//! The small pieces checked one by one against values the TypeScript computed: the generator,
//! canonical JSON, keccak, ranking, payouts, settlement hashes and seeds; and refused logs.
use mine_conformance::high_card::HighCard;
use mine_conformance::{field, int, ints, list, read, read_json, text};
use mine_core::{
    derive_round_seed, encode_log, hash_log, hex, keccak256, local_seed, parse_seed, payout_shares,
    payouts, rank, replay, scores_hash, settle_scores, settle_scores_hash, Action, Heat,
    HeatConfig, Json, Rng, Scheme, SeatInit, SeedSource,
};

fn draws(rng: &mut Rng, n: u64) -> Json {
    Json::Arr((0..8).map(|_| Json::Int(rng.int(n) as i64)).collect())
}

#[test]
fn the_generator_draws_the_same_numbers() {
    let v = read_json("direct.json");
    let rngs = field(&v, "rngs");
    for case in list(field(rngs, "seeded")) {
        assert_eq!(
            &draws(&mut Rng::seeded(int(field(case, "seed")) as i32), 1 << 32),
            field(case, "u32"),
            "seeded {}",
            case.canonical()
        );
    }
    for case in list(field(rngs, "fromSeed")) {
        let seed = parse_seed(text(field(case, "seed"))).expect("a seed");
        assert_eq!(
            &draws(&mut Rng::from_seed(&seed), 1 << 32),
            field(case, "u32")
        );
        let mut a = Rng::from_seed(&seed);
        a.next_u32();
        assert_eq!(
            Rng::from_state(a.state()),
            a,
            "a generator restored from its state is the same generator"
        );
    }
    for case in list(field(rngs, "ints")) {
        assert_eq!(
            &draws(
                &mut Rng::seeded(int(field(case, "seed")) as i32),
                int(field(case, "n")) as u64
            ),
            field(case, "values"),
            "int({})",
            int(field(case, "n"))
        );
    }
}

#[test]
fn canonical_json_and_keccak_agree() {
    let v = read_json("direct.json");
    for case in list(field(&v, "canonicals")) {
        let canonical = Json::parse(text(field(case, "text")))
            .expect("parses")
            .canonical();
        assert_eq!(canonical, text(field(case, "canonical")));
        assert_eq!(
            hex(&keccak256(canonical.as_bytes())),
            text(field(case, "keccak"))
        );
    }
    for refused in [
        "1.5",
        "1e3",
        "[1,]",
        "{\"a\":1,}",
        "01",
        "\"\\ud800\"",
        "nul",
        "[1] 2",
    ] {
        assert!(Json::parse(refused).is_err(), "{refused} must not parse");
    }
}

#[test]
fn ranking_payouts_and_settlement_hashes_agree() {
    let v = read_json("direct.json");
    let cases = list(field(&v, "ranks"));
    assert!(cases.len() >= 200);
    for case in cases {
        let scores = ints(field(case, "scores"));
        let bps: Vec<u32> = ints(field(case, "bps"))
            .into_iter()
            .map(|b| b as u32)
            .collect();
        let pool: u128 = text(field(case, "pool")).parse().expect("a pool");
        let r = rank(&scores);
        assert_eq!(Json::arr(r.ranks.iter().copied()), *field(case, "ranks"));
        assert_eq!(
            Json::Arr(
                r.places
                    .iter()
                    .map(|g| Json::arr(g.iter().copied()))
                    .collect()
            ),
            *field(case, "places")
        );
        assert_eq!(
            Json::Arr(
                payout_shares(&r.places, &bps)
                    .iter()
                    .map(|&(b, n)| Json::arr([b, n]))
                    .collect()
            ),
            *field(case, "shares")
        );
        assert_eq!(
            Json::Arr(
                payouts(&r.places, &bps, pool)
                    .iter()
                    .map(|p| Json::Str(p.to_string()))
                    .collect()
            ),
            *field(case, "payouts")
        );
        assert_eq!(hex(&scores_hash(&scores)), text(field(case, "scoresHash")));
        for (name, scheme) in [
            ("places", Scheme::Places),
            ("byScore", Scheme::ByScore),
            ("lastPlacePays", Scheme::LastPlacePays),
        ] {
            let want = field(field(case, "settle"), name);
            let got = settle_scores(&scores, Some(scheme));
            assert_eq!(
                Json::Arr(got.iter().map(|s| Json::Str(s.to_string())).collect()),
                *field(want, "scores"),
                "{name} {:?}",
                scores
            );
            assert_eq!(
                hex(&settle_scores_hash(&got).expect("in range")),
                text(field(want, "hash"))
            );
        }
    }
}

#[test]
fn seeds_agree() {
    let v = read_json("direct.json");
    for case in list(field(&v, "local")) {
        let master = text(field(case, "master"));
        assert_eq!(hex(&local_seed(master, None)), text(field(case, "init")));
        for (round, want) in list(field(case, "rounds")).iter().enumerate() {
            assert_eq!(hex(&local_seed(master, Some(round as u32))), text(want));
        }
    }
    for case in list(field(&v, "derived")) {
        let seed = |key| parse_seed(text(field(case, key))).expect("32 bytes");
        assert_eq!(
            hex(&derive_round_seed(
                &seed("secret"),
                int(field(case, "round")) as u32,
                &seed("blockHash")
            )),
            text(field(case, "seed"))
        );
    }
}

/// The first High Card heat of `heats.jsonl`, played again here, and its log: the log hash is the
/// TypeScript's, so the log is the one the TypeScript engine wrote.
fn high_card_log() -> Json {
    let text_all = read("heats.jsonl");
    let v = Json::parse(text_all.lines().next().expect("a High Card heat")).unwrap();
    let c = field(&v, "config");
    let config = HeatConfig {
        game: text(field(c, "game")).to_string(),
        seats: int(field(c, "seats")) as usize,
        buy_in: text(field(c, "buyIn")).to_string(),
        payout_bps: ints(field(c, "payoutBps"))
            .into_iter()
            .map(|b| b as u32)
            .collect(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: field(c, "options").clone(),
    };
    let game = HighCard {
        quick: field(&v, "quick") == &Json::Bool(true),
    };
    let seeds = SeedSource::Local(text(field(&v, "master")).to_string());
    let mut heat = Heat::new(game, text(field(&v, "id")), config, seeds).unwrap();
    for input in list(field(&v, "inputs")) {
        let input = list(input);
        match text(&input[0]) {
            "j" => {
                let _ = heat.join(SeatInit {
                    name: text(field(&input[1], "name")).to_string(),
                    bot: field(&input[1], "bot").as_bool().unwrap(),
                    key: None,
                    paid: None,
                });
            }
            "s" => {
                heat.start(int(&input[1])).unwrap();
            }
            "a" => {
                let action = Action::from_json(&input[3]).unwrap();
                heat.act(int(&input[1]) as usize, &action, int(&input[2]));
            }
            "t" => {
                heat.tick(int(&input[1]));
            }
            other => panic!("the first High Card heat has no {other} input"),
        }
    }
    let log = encode_log(&heat.log().expect("the heat began"));
    assert_eq!(hex(&hash_log(&log)), text(field(&v, "logHash")));
    Json::parse(&log).unwrap()
}

/// A log changed in any way is refused, with the reason the engine gives (`mine_core::replay`):
/// the checks the TypeScript's tampered Roulette logs made, on the engine's own reference game.
#[test]
fn a_tampered_log_is_refused_for_its_reason() {
    let log = high_card_log();
    let base = log.canonical();
    assert!(replay(&base, HighCard { quick: true }).is_ok());
    let edit = |f: &dyn Fn(&mut std::collections::BTreeMap<String, Json>)| {
        let Json::Obj(mut l) = log.clone() else {
            panic!()
        };
        f(&mut l);
        Json::Obj(l).canonical()
    };
    let actions = |l: &mut std::collections::BTreeMap<String, Json>| -> Vec<Json> {
        l["actions"].as_arr().unwrap().to_vec()
    };
    let pick = Json::obj([("type", Json::from("pick")), ("n", Json::Int(3))]);
    let cases: Vec<(String, &str)> = vec![
        (
            edit(&|l| {
                let mut a = actions(l);
                a.push(Json::Arr(vec![
                    Json::Int(50),
                    Json::Int(0),
                    Json::Int(10),
                    pick.clone(),
                ]));
                l.insert("actions".into(), Json::Arr(a));
            }),
            "bad log: actions after the end",
        ),
        (
            edit(&|l| {
                let mut a = actions(l);
                let Json::Arr(first) = &mut a[0] else {
                    panic!()
                };
                first[2] = Json::Int(4_000);
                l.insert("actions".into(), Json::Arr(a));
            }),
            "bad log: action 1 is out of order",
        ),
        (
            edit(&|l| {
                let Json::Arr(r) = l.get_mut("rounds").unwrap() else {
                    panic!()
                };
                r[1] = Json::Null;
            }),
            "bad log: round 1 has no seed",
        ),
        (
            edit(&|l| {
                let init = l["init"].clone();
                let Json::Arr(r) = l.get_mut("rounds").unwrap() else {
                    panic!()
                };
                r.push(init);
            }),
            "bad log: seeds the heat never used",
        ),
        (
            edit(&|l| {
                let Json::Obj(c) = l.get_mut("config").unwrap() else {
                    panic!()
                };
                c.insert("game".into(), Json::from("craps"));
            }),
            "bad log: this log is for craps",
        ),
        (
            edit(&|l| {
                let Json::Arr(seats) = l.get_mut("seats").unwrap() else {
                    panic!()
                };
                seats.pop();
            }),
            "bad log: seat count",
        ),
        (
            edit(&|l| {
                l.insert("v".into(), Json::Int(2));
            }),
            "bad log: version",
        ),
        (
            edit(&|l| {
                let up = l["init"]
                    .as_str()
                    .unwrap()
                    .to_uppercase()
                    .replace("0X", "0x");
                l.insert("init".into(), Json::Str(up));
            }),
            "bad log: init seed",
        ),
        (
            edit(&|l| {
                l.insert("extra".into(), Json::Int(1));
            }),
            "bad log: not canonical",
        ),
        (format!("{base} "), "bad log: not canonical"),
        ("not json".to_string(), "bad log: not JSON"),
        (
            edit(&|l| {
                let Json::Obj(c) = l.get_mut("config").unwrap() else {
                    panic!()
                };
                c.insert("scheme".into(), Json::from("winnerTakesAll"));
            }),
            "bad log: scheme",
        ),
    ];
    for (text, why) in &cases {
        assert_eq!(
            replay(text, HighCard { quick: true }).expect_err("a tampered log must not replay"),
            *why,
            "{text}"
        );
    }
}
