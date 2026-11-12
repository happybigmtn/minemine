//! The Rust house bots play the heat the TypeScript bots play: the same seed, field and timing
//! give the same log.
use mine_bots::{house_timing, play_heat, StrategyDoc, BOT_TIMING};
use mine_conformance::{field, int, ints, list, read_json, text};
use mine_core::{hex, payout_for, HeatConfig, Json};
use mine_roulette::Roulette;

#[test]
fn rust_bots_play_the_same_heats() {
    let v = read_json("bots.json");
    let cases = list(&v);
    let mut differ = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let seats = int(field(case, "seats")) as usize;
        let docs: Vec<StrategyDoc> = list(field(case, "field"))
            .iter()
            .map(|d| StrategyDoc::from_json(d).expect("a strategy"))
            .collect();
        let timing = if field(case, "timing") == &Json::from("house") {
            house_timing()
        } else {
            BOT_TIMING
        };
        let config = HeatConfig {
            game: "roulette".into(),
            seats,
            buy_in: "0".into(),
            payout_bps: payout_for(&Roulette, seats).expect("a payout"),
            scheme: None,
            heats: None,
            tally: None,
            room: None,
            options: field(case, "options").clone(),
        };
        let played = play_heat(
            Roulette,
            int(field(case, "seed")) as i32,
            config,
            &docs,
            timing,
        )
        .expect("the heat plays");
        if hex(&played.result.log_hash) != text(field(case, "logHash"))
            || played.result.scores != ints(field(case, "scores"))
            || played.ms != int(field(case, "ms"))
        {
            differ.push(i);
        }
    }
    println!(
        "{} bot-played heats compared, {} differ",
        cases.len(),
        differ.len()
    );
    assert!(
        differ.is_empty(),
        "heats {:?} differ from the TypeScript bots",
        &differ[..differ.len().min(10)]
    );
    assert!(cases.len() >= 200 || std::env::var("MINE_VECTORS").is_ok());
}
