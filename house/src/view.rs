//! The casino as JSON, for the gateway, the agent catalogue and the web light client
//! (`docs/build/HOUSE-API.md`, "JSON"). Amounts are decimal strings of the smallest unit (10^-18
//! MINE, or of an EDGE); fractions are `"n/d"` strings. Everything here is computed from proven
//! leaves or from the vendored rules, never from a figure the page sent.

use crate::games::{self, Bet, QUANTUM};
use crate::round::{self, Quote};
use crate::rules::Entry;
use crate::state::{Joining, Record, Round, Shared, Stage, Totals};
use mine_core::{hex, Json};
use mine_kernel::{EdgeAccount, GameId, HouseBank, HouseParams, Queued, State as Kernel};

fn amount(v: u128) -> Json {
    Json::Str(v.to_string())
}

fn frac(num: u128, den: u128) -> Json {
    Json::Str(format!("{num}/{den}"))
}

fn bets(list: &[Bet]) -> Json {
    Json::Arr(
        list.iter()
            .map(|b| {
                Json::obj([
                    ("kind", Json::Int(b.kind as i64)),
                    ("amount", amount(b.amount)),
                ])
            })
            .collect(),
    )
}

/// One catalogue row.
pub fn entry(e: &Entry) -> Json {
    Json::obj([
        ("kind", Json::Int(e.kind as i64)),
        ("label", Json::Str(e.label.clone())),
        ("mnemonic", Json::Str(e.mnemonic.clone())),
        ("wager", Json::Str(e.wager.into())),
        ("pays", Json::Str(format!("{} to 1", e.pays))),
        ("profitPerUnit", Json::Int(e.pays as i64)),
        ("halfBackOnTie", Json::Bool(e.half_on_tie)),
        ("edge", frac(e.edge.num, e.edge.den)),
        ("removable", Json::Bool(e.removable)),
    ])
}

/// A game's whole catalogue, with its limits: what an agent needs to play it.
pub fn catalogue(game: GameId) -> Json {
    Json::obj([
        ("game", Json::Int(i64::from(game.0))),
        (
            "name",
            Json::Str(games::name(game).unwrap_or("unknown").into()),
        ),
        ("leastBet", amount(games::LEAST_BET)),
        ("quantum", amount(QUANTUM)),
        ("mostBets", Json::Int(games::MOST_BETS as i64)),
        (
            "bets",
            Json::Arr(games::catalogue(game).iter().map(entry).collect()),
        ),
    ])
}

/// A book's quote as the kernel would freeze it, or the reason it is refused.
pub fn quote(game: GameId, list: &[Bet]) -> Json {
    match round::quote(game, list) {
        Ok(q) => quote_json(&q),
        Err(e) => Json::obj([("error", Json::Str(e.into()))]),
    }
}

fn quote_json(q: &Quote) -> Json {
    Json::obj([
        ("stake", amount(q.stake)),
        ("mostStake", amount(q.most_stake)),
        ("maxProfit", amount(q.max_profit)),
        ("cost", amount(q.cost)),
        ("costFrac", amount(q.cost_frac)),
        ("long", Json::Bool(q.long)),
    ])
}

fn seed(target: &mine_table::SeedId) -> [(&'static str, Json); 2] {
    [
        ("term", Json::Str(target.term.to_string())),
        ("view", Json::Str(target.view.to_string())),
    ]
}

/// An open round: what it has shown so far, never an outcome still to come.
pub fn round(r: &Round) -> Json {
    let is = |s: &str| ("is", Json::Str(s.into()));
    let stage = match r.stage {
        Stage::Seed { target } => {
            let [t, v] = seed(&target);
            Json::obj([is("seed"), t, v])
        }
        Stage::Choose { deadline_ms } => Json::obj([
            is("choose"),
            (
                "deadlineMs",
                if deadline_ms == u64::MAX {
                    Json::Null
                } else {
                    Json::Str(deadline_ms.to_string())
                },
            ),
        ]),
        Stage::Joining => Json::obj([is("joining")]),
        Stage::Stepping => Json::obj([is("stepping")]),
        Stage::Settling => Json::obj([is("settling")]),
        Stage::Broken => Json::obj([is("returning")]),
    };
    Json::obj([
        ("id", Json::Str(r.id.to_string())),
        ("account", Json::Str(hex(&r.account.0))),
        ("game", Json::Int(i64::from(r.game.0))),
        ("bets", bets(&r.bets)),
        ("quote", quote_json(&r.quote)),
        ("stake", amount(r.stake)),
        ("height", Json::Str(r.height.to_string())),
        ("step", Json::Int(i64::from(r.step))),
        ("shown", Json::Str(hex(&r.shown))),
        ("tx", Json::Str(hex(&r.tx))),
        (
            "shared",
            r.shared.map_or(Json::Null, |id| Json::Str(id.to_string())),
        ),
        ("stage", stage),
    ])
}

/// An open shared round.
pub fn shared(s: &Shared) -> Json {
    let stage = match s.stage {
        Joining::Open { until_ms } => Json::obj([
            ("is", Json::Str("open".into())),
            ("untilMs", Json::Str(until_ms.to_string())),
        ]),
        Joining::Seed { target } => {
            let [t, v] = seed(&target);
            Json::obj([("is", Json::Str("seed".into())), t, v])
        }
    };
    Json::obj([
        ("id", Json::Str(s.id.to_string())),
        ("game", Json::Int(i64::from(s.game.0))),
        (
            "books",
            Json::Arr(s.books.iter().map(|b| Json::Str(b.to_string())).collect()),
        ),
        ("exposure", amount(s.exposure)),
        ("stage", stage),
    ])
}

/// A settled round.
pub fn record(x: &Record) -> Json {
    Json::obj([
        ("id", Json::Str(x.id.to_string())),
        ("tx", Json::Str(hex(&x.tx))),
        ("game", Json::Int(i64::from(x.game.0))),
        ("bets", bets(&x.bets)),
        (
            "returns",
            Json::Arr(x.returns.iter().map(|v| amount(*v)).collect()),
        ),
        ("outcome", Json::Str(hex(&x.outcome))),
        ("edge", amount(x.edge)),
        ("paid", amount(x.paid)),
        ("queued", amount(x.queued)),
        ("height", Json::Str(x.height.to_string())),
    ])
}

/// An account's totals at a game.
pub fn totals(t: &Totals) -> Json {
    Json::obj([
        ("rounds", Json::Str(t.rounds.to_string())),
        ("staked", amount(t.staked)),
        ("returned", amount(t.returned)),
        ("edge", amount(t.edge)),
    ])
}

/// The house: its money, its tier, its queue's length and its EDGE (from its leaf and the
/// parameters).
pub fn bank(b: &HouseBank, p: &HouseParams) -> Json {
    let equity = b.cash.saturating_sub(b.queue_debt);
    let tier = if equity < p.tier2_from {
        1
    } else if equity < p.tier3_from {
        2
    } else {
        3
    };
    Json::obj([
        ("cash", amount(b.cash)),
        ("equity", amount(equity)),
        ("tier", Json::Int(tier)),
        ("capacity", amount(equity.max(p.k_min))),
        ("retained", amount(b.retained)),
        ("allocation", amount(b.allocation)),
        ("won", amount(b.won)),
        ("paid", amount(b.paid)),
        ("queueDebt", amount(b.queue_debt)),
        ("queueHead", Json::Str(b.queue_head.to_string())),
        ("queueTail", Json::Str(b.queue_tail.to_string())),
        ("openProfit", amount(b.open_profit)),
        ("nextRound", Json::Str(b.next_round.to_string())),
        ("dayWon", amount(b.day_won)),
        ("dayLost", amount(b.day_lost)),
        ("closed", Json::Str(b.closed.to_string())),
        ("eligibleEdge", amount(b.supply)),
        ("issuedEdge", amount(b.issued)),
        ("index", amount(b.index)),
        ("committed", amount(b.committed)),
        ("claimed", amount(b.claimed)),
        ("games", Json::Int(i64::from(b.games))),
        ("tier2From", amount(p.tier2_from)),
        ("tier3From", amount(p.tier3_from)),
        ("floor", amount(p.floor)),
        ("kMin", amount(p.k_min)),
        ("genesisStake", amount(p.genesis_stake)),
        ("sunsetDay", Json::Str(p.sunset_day.to_string())),
        ("leastBook", amount(p.min_stake)),
    ])
}

/// An account's EDGE, settled to the last close: pending by day, eligible, and the MINE it may
/// claim.
pub fn edge(a: &EdgeAccount) -> Json {
    Json::obj([
        (
            "pending",
            Json::Arr(
                a.pending
                    .iter()
                    .map(|(day, units)| {
                        Json::obj([
                            ("day", Json::Str(day.to_string())),
                            ("units", amount(*units)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "pendingTotal",
            amount(a.pending.iter().map(|(_, u)| *u).sum()),
        ),
        ("eligible", amount(a.eligible)),
        ("claimable", amount(a.accrued)),
        ("claimableFrac", amount(a.accrued_frac)),
        ("claimed", amount(a.claimed)),
        ("checkpoint", amount(a.checkpoint)),
    ])
}

/// A waiting winner.
pub fn queued(entry: u64, q: &Queued, head: u64) -> Json {
    Json::obj([
        ("entry", Json::Str(entry.to_string())),
        ("account", Json::Str(hex(&q.account.0))),
        ("owed", amount(q.owed)),
        ("round", Json::Str(q.round.to_string())),
        (
            "place",
            Json::Str((entry - head.min(entry) + 1).to_string()),
        ),
    ])
}

/// The largest stake one bet of `kind` alone would be accepted at now, by A1 to A4 (A1 at 0.5%
/// for a bet above 100 times): the kernel's headroom divided by the bet's profit per unit, down
/// to the quantum. `None` for an unknown bet; zero when the house takes none.
pub fn largest_stake(k: &Kernel, game: GameId, kind: u64) -> Option<u128> {
    let e = games::catalogue(game)
        .into_iter()
        .find(|e| e.kind == kind)?;
    if !mine_kernel::house::is_on(k, game) {
        return Some(0);
    }
    let long = e.pays + 1 > mine_kernel::house::LONG_RETURN;
    let room = mine_kernel::house::headroom(k, game, long);
    let most = (room / e.pays.max(1)).min(games::MOST_STAKE);
    Some(most - most % QUANTUM)
}

/// The largest stake of every bet of a game now, in catalogue order.
pub fn limits(k: &Kernel, game: GameId) -> Json {
    Json::obj([
        ("game", Json::Int(i64::from(game.0))),
        ("on", Json::Bool(mine_kernel::house::is_on(k, game))),
        (
            "headroom",
            amount(mine_kernel::house::headroom(k, game, false)),
        ),
        (
            "longHeadroom",
            amount(mine_kernel::house::headroom(k, game, true)),
        ),
        (
            "largest",
            Json::Arr(
                games::catalogue(game)
                    .iter()
                    .map(|e| amount(largest_stake(k, game, e.kind).unwrap_or(0)))
                    .collect(),
            ),
        ),
    ])
}
