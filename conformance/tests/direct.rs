//! The small pieces checked one by one against values the TypeScript computed: the generator,
//! canonical JSON, keccak, ranking, payouts, settlement hashes, seeds and refused logs.
use mine_conformance::{field, int, ints, list, read_json, text};
use mine_core::{
    derive_round_seed, hex, keccak256, local_seed, parse_seed, payout_shares, payouts, rank,
    replay, scores_hash, settle_scores, settle_scores_hash, Json, Rng, Scheme,
};
use mine_roulette::Roulette;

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

#[test]
fn a_tampered_log_is_refused_for_the_same_reason() {
    let v = read_json("direct.json");
    let cases = list(field(&v, "tampered"));
    assert!(cases.len() >= 15);
    for case in cases {
        let got =
            replay(text(field(case, "log")), Roulette).expect_err("a tampered log must not replay");
        assert_eq!(got, text(field(case, "error")));
    }
}
