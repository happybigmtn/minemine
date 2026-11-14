//! Recorded house rounds for the app's TypeScript twins (`app/games/*/src/house.ts`), as
//! `docs/build/HOUSE-API.md` describes them: for every game, the seeds, the round's number, the
//! bets, the choices, what was drawn, what each bet returns, the fee and saved; and the draw's
//! own vectors. `docs/build/house-fixtures.json` is the file. Regenerate it with
//! `HOUSE_FIXTURES=write cargo test --release -p mine-house --test fixtures`; otherwise this test
//! checks the committed file is what the chain gives now.

use mine_core::{hex, keccak256, Json};
use mine_house::blackjack;
use mine_house::draw;
use mine_house::games::{self, craps_kind::*, dt_kind, Bet, *};
use mine_house::round::{self, Move, Play, Stepped};
use mine_kernel::house::fee_of;
use mine_kernel::GameId;

const M: u128 = 1_000_000_000_000_000_000;

fn seed(label: &str, i: u32) -> [u8; 32] {
    keccak256(format!("fixture/{label}/{i}").as_bytes())
}

fn s(v: impl ToString) -> Json {
    Json::Str(v.to_string())
}

/// Plays a round to its end with the given choices (Blackjack's 0 stand and 1 hit, Sprint's card),
/// one seed a step, and records it.
fn play(label: &str, game: GameId, id: u64, bets: &[Bet], choices: &[u8]) -> Json {
    let (stake, cover) = round::cover(game, bets).expect("the fixture's bets are bets");
    let (mut state, mut next) = (Play::Fresh, Move::Open);
    let mut seeds = Vec::new();
    let mut steps = Vec::new();
    let mut choices = choices.iter();
    let settled = loop {
        let sd = seed(label, seeds.len() as u32);
        seeds.push(s(hex(&sd)));
        let got = round::step(game, id, bets, &state, next, &sd).expect("a legal step");
        steps.push(s(match next {
            Move::Open => "open".to_string(),
            Move::Hit => "hit".to_string(),
            Move::Stand => "stand".to_string(),
            Move::Card(c) => format!("card {c}"),
        }));
        match got {
            Stepped::Done(x) => break x,
            Stepped::Then(p, m) => {
                state = p;
                next = m;
            }
            Stepped::Choose(p) => {
                let c = *choices.next().expect("a choice for every decision");
                next = round::move_of(game, c).expect("a choice");
                state = p;
            }
        }
    };
    let returned = settled.returned();
    let fee = fee_of(stake, returned, 200);
    Json::obj([
        ("label", s(label)),
        ("game", Json::Int(i64::from(game.0))),
        ("round", s(id)),
        (
            "bets",
            Json::Arr(
                bets.iter()
                    .map(|b| Json::obj([("kind", s(b.kind)), ("amount", s(b.amount))]))
                    .collect(),
            ),
        ),
        ("stake", s(stake)),
        ("cover", s(cover)),
        ("seeds", Json::Arr(seeds)),
        ("steps", Json::Arr(steps)),
        (
            "outcome",
            Json::Arr(
                settled
                    .outcome
                    .iter()
                    .map(|v| Json::Int(i64::from(*v)))
                    .collect(),
            ),
        ),
        (
            "returns",
            Json::Arr(settled.returns.iter().map(s).collect()),
        ),
        ("returned", s(returned)),
        ("fee", s(fee)),
        ("reference", s(settled.reference)),
        ("saved", s(settled.reference as i128 - fee as i128)),
    ])
}

fn fixtures() -> Json {
    let bet = |kind: u64, amount: u128| Bet { kind, amount };
    let mut rounds = Vec::new();
    // Roulette: one number, a sixth, a half, and a near hedge.
    for (i, bets) in [
        vec![bet(1 << 16, 3 * M)],
        vec![bet(0b111111 << 6, 2 * M + 7)],
        vec![bet(0x0_AAAA_AAAA, 10 * M), bet(0x5_5555_5555, 5 * M)],
        vec![bet(1, M), bet((1 << 36) - 2, 35 * M), bet(1 << 35, M / 3)],
    ]
    .into_iter()
    .enumerate()
    {
        rounds.push(play(
            &format!("roulette-{i}"),
            ROULETTE,
            100 + i as u64,
            &bets,
            &[],
        ));
    }
    for (i, bets) in [
        vec![bet(dt_kind(false, 1), 5 * M)],
        vec![bet(dt_kind(true, 3), 2 * M), bet(dt_kind(false, 9), M / 7)],
        vec![bet(dt_kind(false, 1), M), bet(dt_kind(true, 1), M)],
        vec![bet(dt_kind(true, 6), 777_777_777_777_777_777)],
    ]
    .into_iter()
    .enumerate()
    {
        rounds.push(play(
            &format!("dragon-tiger-{i}"),
            DRAGON_TIGER,
            200 + i as u64,
            &bets,
            &[],
        ));
    }
    for (i, bets) in [
        vec![bet(YES + 6, 5 * M)],
        vec![bet(NO + 4, 3 * M), bet(YES + 2, M / 2), bet(PASS, 2 * M)],
        vec![bet(DONT_PASS, 4 * M), bet(YES + 11, M)],
        vec![bet(YES + 8, 5 * M), bet(NO + 8, 6 * M)],
        vec![
            bet(YES + 12, M),
            bet(NO + 12, M),
            bet(YES + 3, M),
            bet(NO + 10, M),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        rounds.push(play(
            &format!("craps-{i}"),
            CRAPS,
            300 + i as u64,
            &bets,
            &[],
        ));
    }
    for (i, bets) in [
        vec![bet(1, 10 * M)],
        vec![bet(20, M / 10)],
        vec![bet(7, 3 * M), bet(14, M)],
    ]
    .into_iter()
    .enumerate()
    {
        rounds.push(play(
            &format!("the-well-{i}"),
            THE_WELL,
            400 + i as u64,
            &bets,
            &[],
        ));
    }
    for (i, bets) in [
        vec![bet(2, 4 * M)],
        vec![bet(6, M)],
        vec![bet(3, 2 * M), bet(5, M)],
    ]
    .into_iter()
    .enumerate()
    {
        rounds.push(play(
            &format!("hold-the-line-{i}"),
            HOLD_THE_LINE,
            500 + i as u64,
            &bets,
            &[],
        ));
    }
    // Sprint: the card chosen as the floor allows.
    for i in 0..4u64 {
        let label = format!("sprint-{i}");
        let floor = 5 + draw::int(&seed(&label, 0), 600 + i, 0, 7) as u8;
        let playable: Vec<u8> = (1..=8)
            .filter(|c| games::sprint_playable(floor, *c))
            .collect();
        let card = playable[i as usize % playable.len()];
        rounds.push(play(
            &label,
            SPRINT,
            600 + i,
            &[bet(0, 3 * M + i as u128)],
            &[card],
        ));
    }
    // Blackjack: stand at once, hit once then stand, and hit as long as the rule allows.
    for (i, choices) in [
        vec![0u8; 6],
        vec![1, 0, 0, 0, 0, 0],
        vec![1u8; 6],
        vec![1, 1, 0, 0, 0, 0],
    ]
    .into_iter()
    .enumerate()
    {
        // A hand asks only while it may hit, so a hit is always legal when asked; six choices
        // cover the most a hand can ask (five hits and a stand).
        rounds.push(play(
            &format!("blackjack-{i}"),
            BLACKJACK,
            900 + i as u64,
            &[bet(0, 2 * M)],
            &choices,
        ));
    }
    let draws: Vec<Json> = [(0u32, 36u128), (1, 13), (5, 21), (7, 1 << 100)]
        .iter()
        .map(|(i, n)| {
            let sd = seed("draw", *i);
            Json::obj([
                ("seed", s(hex(&sd))),
                ("round", s(42)),
                ("i", Json::Int(i64::from(*i))),
                ("n", s(n)),
                ("word0", s(draw::word(&sd, 42, *i, 0))),
                ("int", s(draw::int(&sd, 42, *i, *n))),
            ])
        })
        .collect();
    let mut stands = Vec::new();
    for up in 1..=10u8 {
        for t in [12u8, 16, 17, 18, 19, 20, 21] {
            stands.push(Json::obj([
                ("up", Json::Int(i64::from(up))),
                ("total", Json::Int(i64::from(t))),
                ("pays", s(blackjack::stand_price(t, false, up).text())),
            ]));
        }
    }
    Json::obj([
        ("about", s("Recorded house rounds from chain/house (tests/fixtures.rs). Amounts are units of 10^-18 MINE; seeds are hex. docs/build/HOUSE-API.md.")),
        ("feeBps", Json::Int(200)),
        ("rounds", Json::Arr(rounds)),
        ("draws", Json::Arr(draws)),
        ("blackjackStands", Json::Arr(stands)),
    ])
}

#[test]
fn the_recorded_rounds_are_the_chains() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/build/house-fixtures.json");
    let text = pretty(&fixtures(), 0) + "\n";
    if std::env::var("HOUSE_FIXTURES").as_deref() == Ok("write") {
        std::fs::write(&path, &text).expect("write the fixtures");
        return;
    }
    let committed = std::fs::read_to_string(&path).expect("docs/build/house-fixtures.json");
    assert!(
        committed == text,
        "the fixtures are stale: regenerate them (see this file's head)"
    );
}

/// JSON with two-space indents, keys in order.
fn pretty(j: &Json, depth: usize) -> String {
    let pad = "  ".repeat(depth + 1);
    let end = "  ".repeat(depth);
    match j {
        Json::Arr(items) if !items.is_empty() => {
            let inner: Vec<String> = items
                .iter()
                .map(|x| format!("{pad}{}", pretty(x, depth + 1)))
                .collect();
            format!("[\n{}\n{end}]", inner.join(",\n"))
        }
        Json::Obj(map) if !map.is_empty() => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{pad}{}: {}",
                        Json::Str(k.clone()).canonical(),
                        pretty(v, depth + 1)
                    )
                })
                .collect();
            format!("{{\n{}\n{end}}}", inner.join(",\n"))
        }
        other => other.canonical(),
    }
}
