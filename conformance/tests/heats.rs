//! Drives the Rust heat with the inputs the TypeScript heat was given and requires the same
//! events, states, scores, views, refusals, logs and hashes.
use mine_conformance::high_card::HighCard;
use mine_conformance::{field, int, ints, list, read, read_json, text};
use mine_core::{
    action_cue, hex, keccak256, local_seed, parse_seed, payouts, replay, Action, GameModule, Heat,
    HeatConfig, HeatEvent, HeatStatus, Json, PaidSeat, Scheme, SeatInit, SeedSource,
};
use mine_roulette::Roulette;

fn config(c: &Json) -> HeatConfig {
    HeatConfig {
        game: text(field(c, "game")).to_string(),
        seats: int(field(c, "seats")) as usize,
        buy_in: text(field(c, "buyIn")).to_string(),
        payout_bps: ints(field(c, "payoutBps"))
            .into_iter()
            .map(|b| b as u32)
            .collect(),
        scheme: c
            .get("scheme")
            .map(|s| Scheme::parse(text(s)).expect("a scheme")),
        heats: None,
        tally: None,
        room: None,
        options: field(c, "options").clone(),
    }
}

fn seat_init(j: &Json) -> SeatInit {
    let paid = j.get("paid").map(|p| PaidSeat {
        heat: text(field(p, "heat")).to_string(),
        key: text(field(p, "key")).to_string(),
        buy_in: text(field(p, "buyIn")).to_string(),
        seat: int(field(p, "seat")) as usize,
        reference: text(field(p, "ref")).to_string(),
    });
    SeatInit {
        name: text(field(j, "name")).to_string(),
        bot: field(j, "bot").as_bool().expect("bot"),
        key: j.get("key").map(|k| text(k).to_string()),
        paid,
    }
}

fn refusal_json(r: Option<mine_core::Refusal>) -> Json {
    r.map_or(Json::Null, |r| Json::Str(r.refused))
}

#[derive(Default)]
struct Counts {
    heats: usize,
    inputs: usize,
    events: usize,
    refusals: usize,
    views: usize,
}

struct Player<G: GameModule> {
    heat: Heat<G>,
    roll: [u8; 32],
    step: usize,
    counts: Counts,
}

impl<G: GameModule + Clone> Player<G> {
    /// Compare everything the heat shows after one input with the vector's digest of it.
    fn check(
        &mut self,
        v: &Json,
        input: &[Json],
        events: &[HeatEvent],
        at: i64,
    ) -> Result<(), String> {
        let heat = &self.heat;
        let seats = heat.config().seats;
        let state = heat
            .game()
            .state_json(heat.state().expect("a started heat has a state"));
        let views: Vec<Json> = (0..seats)
            .map(Some)
            .chain([None])
            .map(|seat| {
                heat.view(seat, at)
                    .expect("a started heat has views")
                    .to_json()
            })
            .collect();
        let e = Json::Arr(events.iter().map(HeatEvent::to_json).collect());
        let c = Json::arr(heat.scores());
        // The cue each viewer gets for each accepted action: in a sealed phase only the seat itself sees what it was.
        let viewers = || (0..seats).map(Some).chain([None]);
        let acts = events
            .iter()
            .filter(|e| matches!(e, HeatEvent::Action { .. }));
        let k = Json::Arr(
            acts.map(|e| {
                Json::Arr(
                    viewers()
                        .map(|viewer| {
                            action_cue(e, viewer)
                                .expect("an action has a cue")
                                .to_json()
                        })
                        .collect(),
                )
            })
            .collect(),
        );
        let out = Json::obj([
            ("e", e.clone()),
            ("s", state.clone()),
            ("c", c.clone()),
            ("v", Json::Arr(views.clone())),
            ("k", k),
        ]);
        let digest = keccak256(out.canonical().as_bytes());
        let mut both = self.roll.to_vec();
        both.extend_from_slice(&digest);
        self.roll = keccak256(&both);
        self.counts.inputs += 1;
        self.counts.events += events.len();
        self.counts.views += seats + 1;
        let want = text(input.last().expect("a digest"));
        let step = self.step;
        self.step += 1;
        if let Some(full) = v.get("full") {
            let f = &list(full)[step];
            let shown = Json::Arr(views.clone());
            for (key, got) in [("e", &e), ("s", &state), ("c", &c), ("v", &shown)] {
                if f.get(key).is_some_and(|want| want != got) {
                    return Err(format!(
                        "{key} differs\n  rust {}\n  ts   {}",
                        got.canonical(),
                        field(f, key).canonical()
                    ));
                }
            }
        }
        if &hex(&digest)[2..8] != want {
            return Err(format!(
                "digest {} is not {want}\n  events {}\n  state {}",
                &hex(&digest)[2..8],
                e.canonical(),
                state.canonical()
            ));
        }
        Ok(())
    }
}

fn play(v: &Json) -> Result<Counts, String> {
    match text(field(field(v, "config"), "game")) {
        "roulette" => play_game(v, Roulette),
        "highlow" => play_game(v, mine_highlow::HighLow),
        "craps" => play_game(v, mine_craps::Craps),
        "dragon-tiger" => play_game(v, mine_dragon_tiger::DragonTiger),
        "dream-catcher" => play_game(v, mine_dream_catcher::DreamCatcher),
        "skill-roulette" => play_game(v, mine_skill::Roulette),
        "skill-dragon-tiger" => play_game(v, mine_skill::DragonTiger),
        "skill-craps" => play_game(v, mine_skill::Craps),
        "skill-blackjack" => play_game(v, mine_skill::Blackjack),
        "skill-sprint" => play_game(v, mine_skill::Sprint::default()),
        "skill-the-well" => play_game(v, mine_skill::Well::default()),
        "skill-hold-the-line" => play_game(v, mine_skill::HoldTheLine),
        "high-card" => play_game(
            v,
            HighCard {
                quick: field(v, "quick") == &Json::Bool(true),
            },
        ),
        other => Err(format!("no Rust port of {other}")),
    }
}

fn play_game<G: GameModule + Clone>(v: &Json, game: G) -> Result<Counts, String> {
    let master = text(field(v, "master"));
    let seeds = if field(v, "delaySeeds") == &Json::Bool(true) {
        SeedSource::Fixed {
            init: local_seed(master, None),
            rounds: Vec::new(),
        }
    } else {
        SeedSource::Local(master.to_string())
    };
    let heat = Heat::new(
        game.clone(),
        text(field(v, "id")),
        config(field(v, "config")),
        seeds,
    )?;
    let mut p = Player {
        heat,
        roll: [0; 32],
        step: 0,
        counts: Counts::default(),
    };
    for (n, input) in list(field(v, "inputs")).iter().enumerate() {
        let input = list(input);
        let fail =
            |why: String| format!("input {n} {}: {why}", Json::Arr(input.to_vec()).canonical());
        match text(&input[0]) {
            "j" => {
                let got = match p.heat.join(seat_init(&input[1])) {
                    Ok(seat) => Json::from(seat),
                    Err(r) => Json::Str(r.refused),
                };
                if got != input[2] {
                    return Err(fail(format!("join gave {}", got.canonical())));
                }
            }
            "trim" => {
                let bps: Option<Vec<u32>> = input[1]
                    .as_arr()
                    .map(|b| b.iter().map(|b| int(b) as u32).collect());
                let got = refusal_json(p.heat.trim(bps.as_deref()));
                if got != input[2] {
                    return Err(fail(format!("trim gave {}", got.canonical())));
                }
            }
            "s" => {
                let at = int(&input[1]);
                let events = p.heat.start(at)?;
                p.check(v, input, &events, at).map_err(fail)?;
            }
            tag @ ("a" | "b") => {
                let (seat, at) = (int(&input[1]) as usize, int(&input[2]));
                let (action, want) = if tag == "b" {
                    (Action::new(text(&input[3])), Json::Null)
                } else {
                    (
                        Action::from_json(&input[3]).map_err(|r| fail(r.refused))?,
                        input[4].clone(),
                    )
                };
                let (refusal, events) = p.heat.act(seat, &action, at);
                p.counts.refusals += refusal.is_some() as usize;
                let got = refusal_json(refusal);
                if got != want {
                    return Err(fail(format!("the refusal was {}", got.canonical())));
                }
                p.check(v, input, &events, at).map_err(fail)?;
            }
            "t" => {
                let at = int(&input[1]);
                let events = p.heat.tick(at);
                p.check(v, input, &events, at).map_err(fail)?;
            }
            "l" => {
                let events = p.heat.set_live(
                    int(&input[1]) as usize,
                    int(&input[2]) == 1,
                    input[3].as_int(),
                );
                p.check(v, input, &events, int(&input[4])).map_err(fail)?;
            }
            "seed" => {
                if p.heat.seed_wanted() != Some(int(&input[1]) as u32) {
                    return Err(fail(format!(
                        "the heat wants the seed of {:?}",
                        p.heat.seed_wanted()
                    )));
                }
                p.heat.set_round_seed(
                    int(&input[1]) as u32,
                    parse_seed(text(&input[2])).expect("a seed"),
                );
            }
            other => return Err(fail(format!("unknown input {other}"))),
        }
    }
    if p.heat.status() != HeatStatus::Over {
        return Err("the heat did not end".into());
    }
    let r = p.heat.result().ok_or("the heat has no result")?;
    let places = Json::Arr(
        r.places
            .iter()
            .map(|g| Json::arr(g.iter().copied()))
            .collect(),
    );
    let shares = Json::Arr(r.shares.iter().map(|&(b, n)| Json::arr([b, n])).collect());
    let pool: u128 = text(field(v, "pool")).parse().expect("a pool");
    let paid = payouts(&r.places, &p.heat.config().payout_bps, pool);
    let checks = [
        ("roll", Json::Str(hex(&p.roll))),
        ("scores", Json::arr(r.scores.iter().copied())),
        ("ranks", Json::arr(r.ranks.iter().copied())),
        ("places", places),
        ("shares", shares),
        ("logHash", Json::Str(hex(&r.log_hash))),
        ("scoresHash", Json::Str(hex(&r.scores_hash))),
        (
            "settleScores",
            Json::Arr(
                r.settle_scores
                    .iter()
                    .map(|s| Json::Str(s.to_string()))
                    .collect(),
            ),
        ),
        (
            "payouts",
            Json::Arr(paid.iter().map(|s| Json::Str(s.to_string())).collect()),
        ),
    ];
    for (key, got) in checks {
        if field(v, key) != &got {
            return Err(format!(
                "{key} is {}, the vector has {}",
                got.canonical(),
                field(v, key).canonical()
            ));
        }
    }
    if let Some(log) = v.get("log") {
        if text(log) != r.log {
            return Err(format!(
                "the log differs\n  rust {}\n  ts   {}",
                r.log,
                text(log)
            ));
        }
    }
    let replayed = replay(&r.log, game)?;
    let rounds = Json::Arr(
        replayed
            .round_scores
            .iter()
            .map(|s| Json::arr(s.iter().copied()))
            .collect(),
    );
    if replayed.scores != r.scores
        || replayed.scores_hash != r.scores_hash
        || replayed.shares != r.shares
        || field(v, "roundScores") != &rounds
    {
        return Err("the replay disagrees with the heat".into());
    }
    p.counts.heats = 1;
    Ok(p.counts)
}

#[test]
fn rust_heats_match_the_typescript_engine() {
    let heats = compare("heats.jsonl", "counts.json");
    assert!(heats >= 600 || std::env::var("MINE_VECTORS").is_ok());
}

/// The three skill tables on the shared kit (`chain/skill`), held to the app's rules as they
/// stand (`gen/skill.ts`): Roulette with lanterns, Dragon Tiger and Craps.
#[test]
fn the_skill_tables_match_the_typescript_rules() {
    let heats = compare("skill.jsonl", "skill-counts.json");
    assert!(heats >= 200 || std::env::var("MINE_VECTORS").is_ok());
}

/// Sprint (`gen/skill.ts`, `NAME=sprint ONLY=4 HEATS=300`), held to the app's rules as they stand.
#[test]
fn sprint_matches_the_typescript_rules() {
    let heats = compare("sprint.jsonl", "sprint-counts.json");
    assert!(heats >= 300 || std::env::var("MINE_VECTORS").is_ok());
}

/// How many of Sprint's recorded heats differ when played on the rules with mutation `M`.
fn sprint_caught<const M: u8>() -> usize {
    read("sprint.jsonl")
        .lines()
        .filter(|line| {
            let v = Json::parse(line).expect("a vector is JSON");
            play_game(&v, mine_skill::sprint::Rules::<M>).is_err()
        })
        .count()
}

/// Every deliberate break of one of Sprint's rules (`mine_skill::sprint::mutant`) is caught by
/// the recorded heats: without this, a heat that passed would say little.
#[test]
fn the_sprint_vectors_catch_every_mutant() {
    use mine_skill::sprint::mutant::*;
    let caught = [
        (FLOOR_EDGE, sprint_caught::<FLOOR_EDGE>()),
        (SHORT_SLIP, sprint_caught::<SHORT_SLIP>()),
        (NO_POOL, sprint_caught::<NO_POOL>()),
        (NO_CARRY, sprint_caught::<NO_CARRY>()),
        (FLOOR_FIRST, sprint_caught::<FLOOR_FIRST>()),
        (FLAT_FINISH, sprint_caught::<FLAT_FINISH>()),
        (IDLE_HIGH, sprint_caught::<IDLE_HIGH>()),
        (NO_TIE_DRAW, sprint_caught::<NO_TIE_DRAW>()),
        (BURN_RANKED, sprint_caught::<BURN_RANKED>()),
        (TIE_KEYS_REVERSED, sprint_caught::<TIE_KEYS_REVERSED>()),
    ];
    assert_eq!(caught.len(), ALL.len());
    println!("mutant, heats that differ: {caught:?}");
    for (m, n) in caught {
        assert!(n > 0, "mutant {m} passed every recorded heat");
    }
}

/// The Well (`chain/skill/src/well.rs`), held to `app/games/the-well` by its own recorded heats
/// (`TABLE=the-well` in `gen/skill.ts`): at least 300, byte for byte.
#[test]
fn the_well_matches_the_typescript_rules() {
    let heats = compare("well.jsonl", "well-counts.json");
    assert!(heats >= 300 || std::env::var("MINE_VECTORS").is_ok());
}

/// Each deliberate mutation of The Well's rules is caught by the recorded heats: some heat
/// differs from the TypeScript. A mutation they all pass would be a rule the vectors do not hold.
#[test]
fn every_mutation_of_the_wells_rules_is_caught() {
    use mine_skill::well::{mutant, WellWith};
    let text = read("well.jsonl");
    let heats: Vec<Json> = text
        .lines()
        .map(|l| Json::parse(l).expect("a vector is JSON"))
        .collect();
    // How many heats differ under the mutation.
    let caught = |play: &dyn Fn(&Json) -> Result<Counts, String>| -> usize {
        heats.iter().filter(|v| play(v).is_err()).count()
    };
    let mut missed = Vec::new();
    for m in mutant::ALL {
        let differ = match m {
            1 => caught(&|v| play_game(v, WellWith::<1>)),
            2 => caught(&|v| play_game(v, WellWith::<2>)),
            3 => caught(&|v| play_game(v, WellWith::<3>)),
            4 => caught(&|v| play_game(v, WellWith::<4>)),
            5 => caught(&|v| play_game(v, WellWith::<5>)),
            6 => caught(&|v| play_game(v, WellWith::<6>)),
            7 => caught(&|v| play_game(v, WellWith::<7>)),
            8 => caught(&|v| play_game(v, WellWith::<8>)),
            9 => caught(&|v| play_game(v, WellWith::<9>)),
            10 => caught(&|v| play_game(v, WellWith::<10>)),
            _ => unreachable!("a mutation without a test"),
        };
        println!("mutation {m}: {differ} of {} heats differ", heats.len());
        if differ == 0 {
            missed.push(m);
        }
    }
    assert!(
        missed.is_empty(),
        "mutations no recorded heat catches: {missed:?}"
    );
}

/// Hold the Line (`chain/skill/src/hold_the_line.rs`), held to `app/games/hold-the-line` by its
/// own vector file (`gen/skill.ts`, `GROUP=skill-hold-the-line`): 300 heats, a third of them with
/// a tie ride.
#[test]
fn hold_the_line_matches_the_typescript_rules() {
    let _one = HOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    mine_skill::hold_the_line::mutants::set(0);
    let heats = compare(
        "skill-hold-the-line.jsonl",
        "skill-hold-the-line-counts.json",
    );
    assert!(heats >= 300 || std::env::var("MINE_VECTORS").is_ok());
}

/// The two tests that play Hold the Line take turns: one of them puts faults in its rules.
static HOLD: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Each deliberate fault in Hold the Line's Rust rules (`hold_the_line::mutants`) makes some
/// recorded heat differ from the TypeScript: the comparison is strong enough to see a wrong
/// split, a wrong dark level, a wrong idle seat, a wrong finish, a tie ride that scores, odd
/// units handed out, a miscount of who is on, a wrong number of paid places and misread odds.
#[test]
fn the_heats_catch_every_mutation_of_hold_the_line() {
    use mine_skill::hold_the_line::mutants;
    let _one = HOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = read("skill-hold-the-line.jsonl");
    let lines: Vec<&str> = text.lines().collect();
    let mut missed = Vec::new();
    for &(n, what) in mutants::ALL {
        mutants::set(n);
        let (_, failures) = play_all(&lines);
        println!(
            "fault {n} ({what}): {} of {} heats differ",
            failures.len(),
            lines.len()
        );
        if failures.is_empty() {
            missed.push(what);
        }
    }
    mutants::set(0);
    assert!(missed.is_empty(), "the heats did not catch: {missed:?}");
    assert_eq!(play_all(&lines).1.len(), 0, "the rules are whole again");
}

/// Play every heat of a vector file and require the counts its generator wrote. Returns the heats.
fn compare(file: &str, counts: &str) -> usize {
    let started = std::time::Instant::now();
    let text = read(file);
    let lines: Vec<&str> = text.lines().collect();
    let (total, failures) = play_all(&lines);
    println!(
        "{} heats, {} inputs, {} events, {} refusals, {} views compared in {:?}; {} heats failed",
        total.heats,
        total.inputs,
        total.events,
        total.refusals,
        total.views,
        started.elapsed(),
        failures.len()
    );
    for f in failures.iter().take(3) {
        println!("{}", &f[..f.len().min(3000)]);
    }
    assert!(
        failures.is_empty(),
        "{} heats differ from the TypeScript engine",
        failures.len()
    );
    let counts = read_json(counts);
    for (key, got) in [
        ("heats", total.heats),
        ("inputs", total.inputs),
        ("events", total.events),
        ("refusals", total.refusals),
        ("views", total.views),
    ] {
        assert_eq!(int(field(&counts, key)) as usize, got, "{key}");
    }
    total.heats
}

/// Play every heat of a vector file on as many threads as there are cores: the counts of the
/// heats that matched, and why each other heat did not, sorted.
fn play_all(lines: &[&str]) -> (Counts, Vec<String>) {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let results: Vec<(i64, Result<Counts, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let lines = &lines;
                scope.spawn(move || {
                    let mine = lines.iter().skip(w).step_by(workers);
                    mine.map(|line| {
                        let v = Json::parse(line).expect("a vector is JSON");
                        (int(field(&v, "index")), play(&v))
                    })
                    .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a worker finished"))
            .collect()
    });
    let mut total = Counts::default();
    let mut failures = Vec::new();
    for (index, result) in results {
        match result {
            Ok(c) => {
                total.heats += c.heats;
                total.inputs += c.inputs;
                total.events += c.events;
                total.refusals += c.refusals;
                total.views += c.views;
            }
            Err(why) => failures.push(format!("heat {index}: {why}")),
        }
    }
    failures.sort();
    (total, failures)
}
