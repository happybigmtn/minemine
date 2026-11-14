//! House mode as JSON, for the gateway and the web light client: an open round with its prices,
//! a settled round, an account's totals and the bank (`docs/build/HOUSE-API.md`, "JSON").
//! Amounts are decimal strings of the smallest unit; fractions are `"n/d"` strings.

use crate::games::{self, Bet};
use crate::round::Play;
use crate::state::{Record, Round, Stage, Totals};
use mine_core::{hex, Json};
use mine_kernel::state::HouseBank;
use mine_kernel::HouseParams;

fn amount(v: u128) -> Json {
    Json::Str(v.to_string())
}

fn bets(list: &[Bet]) -> Json {
    Json::Arr(
        list.iter()
            .map(|b| {
                Json::obj([
                    ("kind", Json::Str(b.kind.to_string())),
                    ("amount", amount(b.amount)),
                ])
            })
            .collect(),
    )
}

/// An open round, with what each choice open to it pays.
pub fn round(r: &Round) -> Json {
    let stage = match r.stage {
        Stage::Seed { target, .. } => Json::obj([
            ("is", Json::Str("seed".into())),
            ("term", Json::Str(target.term.to_string())),
            ("view", Json::Str(target.view.to_string())),
        ]),
        Stage::Choose { until } => Json::obj([
            ("is", Json::Str("choose".into())),
            ("untilMs", Json::Str(until.to_string())),
        ]),
        Stage::Settling => Json::obj([("is", Json::Str("settling".into()))]),
        Stage::Broken => Json::obj([("is", Json::Str("returning".into()))]),
    };
    let play = match &r.play {
        Play::Fresh => Json::Null,
        Play::Floor(floor) => Json::obj([
            ("floor", Json::Int(i64::from(*floor))),
            (
                "cards",
                Json::Arr(
                    (1..=8u8)
                        .filter(|c| games::sprint_playable(*floor, *c))
                        .map(|c| {
                            let k = games::sprint_stays(*floor, c);
                            Json::obj([
                                ("card", Json::Int(i64::from(c))),
                                ("stays", Json::Int(k as i64)),
                                ("pays", Json::Str(crate::frac::Ratio::new(5, k).text())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "default",
                Json::Int(i64::from(games::sprint_default(*floor))),
            ),
        ]),
        Play::Hand(h) => Json::obj([
            (
                "cards",
                Json::Arr(h.cards.iter().map(|c| Json::Int(i64::from(*c))).collect()),
            ),
            ("up", Json::Int(i64::from(h.up))),
            ("total", Json::Int(i64::from(h.total()))),
            ("ride", Json::Str(h.ride.text())),
            ("stand", Json::Str(h.stand_return().text())),
            ("hit", Json::Str(h.hit_price().text())),
            ("mayHit", Json::Bool(h.may_hit())),
        ]),
    };
    Json::obj([
        ("round", Json::Str(r.id.to_string())),
        ("account", Json::Str(hex(&r.account.0))),
        ("game", Json::Int(i64::from(r.game.0))),
        ("bets", bets(&r.bets)),
        ("stake", amount(r.stake)),
        ("cover", amount(r.cover)),
        ("step", Json::Int(i64::from(r.step))),
        ("stage", stage),
        ("play", play),
    ])
}

/// A settled round.
pub fn record(x: &Record) -> Json {
    Json::obj([
        ("round", Json::Str(x.id.to_string())),
        ("game", Json::Int(i64::from(x.game.0))),
        ("bets", bets(&x.bets)),
        (
            "returns",
            Json::Arr(x.returns.iter().map(|v| amount(*v)).collect()),
        ),
        ("returned", amount(x.returns.iter().sum())),
        (
            "outcome",
            Json::Arr(x.outcome.iter().map(|v| Json::Int(i64::from(*v))).collect()),
        ),
        ("fee", amount(x.fee)),
        ("saved", Json::Str(x.saved.to_string())),
        ("height", Json::Str(x.height.to_string())),
    ])
}

/// An account's totals at a table.
pub fn totals(t: &Totals) -> Json {
    Json::obj([
        ("rounds", Json::Str(t.rounds.to_string())),
        ("staked", amount(t.staked)),
        ("returned", amount(t.returned)),
        ("fees", amount(t.fees)),
        ("saved", Json::Str(t.saved.to_string())),
    ])
}

/// The bank, and the largest stake an even-money bet and a 36x bet may have against it now.
pub fn bank(b: &HouseBank, p: &HouseParams) -> Json {
    let most = |num: u128, den: u128| {
        amount(mine_kernel::house::largest_stake(
            b.free,
            b.covers,
            num,
            den,
            p.limit_ppm,
            p.covers_bps,
        ))
    };
    Json::obj([
        ("free", amount(b.free)),
        ("covers", amount(b.covers)),
        ("loaned", amount(b.loaned)),
        ("repaid", amount(b.repaid)),
        ("credited", amount(b.credited)),
        ("won", amount(b.won)),
        ("lost", amount(b.lost)),
        ("fees", amount(b.fees)),
        ("nextRound", Json::Str(b.next_round.to_string())),
        ("feeBps", Json::Int(i64::from(p.fee_bps))),
        ("limitPpm", Json::Int(i64::from(p.limit_ppm))),
        ("coversBps", Json::Int(i64::from(p.covers_bps))),
        ("minStake", amount(p.min_stake)),
        ("largestEven", most(2, 1)),
        ("largest36", most(36, 1)),
    ])
}
