//! The casino as JSON, for the gateway, the agent catalogue and the web light client
//! (`docs/build/HOUSE-API.md`, "JSON"). Amounts are decimal strings of the smallest unit (10^-18
//! MINE, or of an EDGE); fractions are `"n/d"` strings. Everything here is computed from proven
//! leaves or from the vendored rules, never from a figure the page sent.

use crate::games::{self, Bet, QUANTUM};
use crate::round::{self, Quote};
use crate::rules::Entry;
use crate::state::{
    Gifts, Glow, Hand, Joining, LadderCycle, Presence, Record, Round, Shared, Stage, Totals,
};
use mine_core::{hex, Json};
use mine_kernel::{
    DayTally, EdgeAccount, GameId, Hearth, HouseBank, HouseParams, JackpotPool, PoolEnd, PoolTerms,
    Queued, State as Kernel,
};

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
    let mut j = Json::obj([
        ("kind", Json::Int(e.kind as i64)),
        ("label", Json::Str(e.label.clone())),
        ("mnemonic", Json::Str(e.mnemonic.clone())),
        ("wager", Json::Str(e.wager.into())),
        (
            "pays",
            Json::Str(match e.ratio {
                Some((n, d)) if d != 1 => format!("{n} to {d}"),
                Some((n, _)) => format!("{n} to 1"),
                None => format!("{} to 1", e.pays),
            }),
        ),
        ("profitPerUnit", Json::Int(e.pays as i64)),
        ("halfBackOnTie", Json::Bool(e.half_on_tie)),
        ("edge", frac(e.edge.num, e.edge.den)),
        ("removable", Json::Bool(e.removable)),
        ("law", law(e)),
    ]);
    // A Ridge bonus bet's paytable: each rung, what it pays and its exact chance from a fresh hand.
    if let (Json::Obj(m), Some(rungs)) = (&mut j, crate::games::craps::ladder_of(e.wager)) {
        m.insert(
            "ladder".into(),
            Json::Arr(
                rungs
                    .iter()
                    .map(|r| {
                        Json::obj([
                            ("at", Json::Int(i64::from(r.at))),
                            ("pays", Json::Str(format!("{} to {}", r.pays.0, r.pays.1))),
                            ("p", Json::Str(r.chance.into())),
                        ])
                    })
                    .collect(),
            ),
        );
    }
    j
}

/// A bet's law from its par-sheet row, where the row is one of a round of one draw: each net per
/// unit and its exact chance, so a screen shows the true chance of each outcome. Null otherwise.
fn law(entry: &Entry) -> Json {
    if entry.wager == "evermore-fall" {
        if let Some(p) = crate::games::evermore::fall_chance(entry.kind) {
            let (net, den) = entry.ratio.unwrap_or((entry.pays, 1));
            return Json::Arr(vec![
                Json::obj([
                    ("p", frac(p.den - p.num, p.den)),
                    ("net", Json::Str("-1/1".into())),
                ]),
                Json::obj([("p", frac(p.num, p.den)), ("net", frac(net, den))]),
            ]);
        }
    }
    mine_edge_rules::law::law(entry.wager)
        .or_else(|| mine_edge_rules::baccarat::law(entry.wager))
        .or_else(|| crate::games::pour::law(entry.wager))
        .or_else(|| crate::games::dragon_tiger::law(entry.wager))
        .or_else(|| crate::games::zenith::law(entry.wager))
        .or_else(|| crate::games::roulette::law(entry.wager))
        .map_or(Json::Null, |l| {
            Json::Arr(
                l.outcomes
                    .iter()
                    .map(|(p, n)| {
                        Json::obj([
                            ("p", frac(p.num, p.den)),
                            ("net", Json::Str(format!("{}/{}", n.num, n.den))),
                        ])
                    })
                    .collect(),
            )
        })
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
        (
            "jackpot",
            games::game(game)
                .and_then(|g| g.jackpot())
                .map_or(Json::Null, |t| terms(&t)),
        ),
    ])
    .with_lightning(game)
}

trait WithLightning {
    fn with_lightning(self, game: GameId) -> Json;
}

impl WithLightning for Json {
    /// A game with lightning also carries its tables, and each bet its table's place; a game
    /// without carries neither, so its catalogue (and the rules hash) is as it was.
    fn with_lightning(self, game: GameId) -> Json {
        let Some(g) = games::game(game).filter(|g| !g.tempers().is_empty()) else {
            return self;
        };
        let Json::Obj(mut fields) = self else {
            return self;
        };
        if let Some(Json::Arr(list)) = fields.get_mut("bets") {
            for (b, e) in list.iter_mut().zip(g.catalogue()) {
                if let (Json::Obj(f), Some(t)) = (b, g.temper(e.kind)) {
                    f.insert("temper".into(), Json::Int(t as i64));
                }
            }
        }
        fields.insert("lightning".into(), tempers(g));
        Json::Obj(fields)
    }
}

/// A jackpot pool's terms: the feed on top of each stake and its share of what a player pays,
/// the reserve's share of the feed, the must-hit ceiling, the most a new pool starts at, the
/// end rule, and the mean jackpot of the must-hit rule, `(start + ceiling) / 2`.
pub fn terms(t: &PoolTerms) -> Json {
    let bps = mine_kernel::jackpot::BPS;
    let f = u128::from(t.feed_bps);
    Json::obj([
        ("feedBps", Json::Int(i64::from(t.feed_bps))),
        // Of all a player pays on the game, f / (1 + f) feeds the pool.
        ("feedShare", frac(f, bps + f)),
        ("reserveBps", Json::Int(i64::from(t.reserve_bps))),
        ("ceiling", amount(t.ceiling)),
        ("start", amount(t.start)),
        // The mean winning level of a pool started at `start`, as feeds become small against the gap.
        (
            "meanLevel",
            amount(t.start / 2 + t.ceiling / 2 + (t.start % 2 + t.ceiling % 2) / 2),
        ),
        (
            "end",
            match t.end {
                PoolEnd::Draw => Json::obj([("is", Json::Str("draw".into()))]),
                PoolEnd::Roll(g) => Json::obj([
                    ("is", Json::Str("roll".into())),
                    ("game", Json::Int(i64::from(g.0))),
                ]),
            },
        ),
        ("rule", Json::Str("delta / (ceiling - balance)".into())),
    ])
}

/// A game's jackpot pool as its leaf holds it, with the exact chance a book of `stake` would win
/// it now (`chanceOf`, when a stake is named) and the chance per unit staked.
pub fn pool(game: GameId, p: &JackpotPool, stake: Option<u128>) -> Json {
    let gap = p.terms.ceiling.saturating_sub(p.balance);
    let chance_of = |s: u128| {
        mine_kernel::jackpot::feed_of(&p.terms, s).map(|feed| {
            let (delta, _) = mine_kernel::jackpot::parts(&p.terms, feed);
            let (n, d) = mine_kernel::jackpot::chance(p, delta);
            frac(n, d)
        })
    };
    Json::obj([
        ("game", Json::Int(i64::from(game.0))),
        ("terms", terms(&p.terms)),
        ("balance", amount(p.balance)),
        ("reserve", amount(p.reserve)),
        ("gap", amount(gap)),
        ("fed", amount(p.fed)),
        ("rolledIn", amount(p.rolled_in)),
        ("won", amount(p.won)),
        ("ended", amount(p.ended)),
        ("wins", Json::Str(p.wins.to_string())),
        (
            "last",
            Json::Arr(
                p.last
                    .iter()
                    .map(|(a, w)| {
                        Json::obj([("account", Json::Str(hex(&a.0))), ("fed", amount(*w))])
                    })
                    .collect(),
            ),
        ),
        (
            "chanceOneMine",
            chance_of(mine_kernel::MINE).unwrap_or(Json::Null),
        ),
        ("chanceOf", stake.and_then(chance_of).unwrap_or(Json::Null)),
    ])
}

/// An account's casino day: staked, returned and its net against the house, the expected cost
/// it paid (the EDGE it earned) since the last close, what it took from the Hearth and what it
/// may still take now (`due`, before the Hearth's balance).
pub fn day(t: &DayTally) -> Json {
    let net = if t.returned >= t.staked {
        (t.returned - t.staked).to_string()
    } else {
        format!("-{}", t.staked - t.returned)
    };
    Json::obj([
        ("day", Json::Str(t.day.to_string())),
        ("staked", amount(t.staked)),
        ("returned", amount(t.returned)),
        ("net", Json::Str(net)),
        ("cost", amount(t.cost)),
        ("costFrac", amount(t.cost_frac)),
        ("taken", amount(t.taken)),
        ("due", amount(mine_kernel::hearth::due(t))),
    ])
}

/// The Hearth.
pub fn hearth(h: &Hearth) -> Json {
    Json::obj([
        ("balance", amount(h.balance)),
        ("given", amount(h.given)),
        ("taken", amount(h.taken)),
        ("gifts", Json::Str(h.gifts.to_string())),
        ("takes", Json::Str(h.takes.to_string())),
        ("left", amount(h.left)),
        ("leftGiven", amount(h.left_given)),
        ("leftPaid", amount(h.left_paid)),
        (
            "rule",
            Json::Str(
                "take at most min(C today, loss today - C today) - taken today, while down on the day by more than C; light left is shared at each close over the day's real losses, weighted by the day's EDGE, capped at the loss beyond C less what was taken".into(),
            ),
        ),
    ])
}

/// An account's presence.
pub fn presence(p: &Presence) -> Json {
    Json::obj([
        ("game", Json::Int(i64::from(p.game.0))),
        ("acceptedMs", Json::Str(p.accepted_ms.to_string())),
        ("acceptedHeight", Json::Str(p.accepted_height.to_string())),
        ("settledHeight", Json::Str(p.settled_height.to_string())),
        ("seenMs", Json::Str(p.seen_ms.to_string())),
    ])
}

/// An account's inbox of glow, newest first.
pub fn inbox(list: &[Glow]) -> Json {
    Json::Arr(
        list.iter()
            .map(|g| {
                Json::obj([
                    ("from", Json::Str(hex(&g.from.0))),
                    ("game", Json::Int(i64::from(g.game.0))),
                    ("height", Json::Str(g.height.to_string())),
                ])
            })
            .collect(),
    )
}

/// The gifts of glow from one account to another.
pub fn gifts(g: &Gifts) -> Json {
    Json::obj([
        ("count", Json::Str(g.count.to_string())),
        ("height", Json::Str(g.height.to_string())),
        ("seq", Json::Str(g.seq.to_string())),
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
        ("feed", amount(q.feed)),
        ("pays", amount(q.stake.saturating_add(q.feed))),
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
        ("strike", strike(&r.strike)),
        (
            "hand",
            r.hand.map_or(Json::Null, |h| Json::Str(h.to_string())),
        ),
    ])
}

/// What a hand of Ridge has come to, from its rolls alone (`craps::story`): every roll in order,
/// the point now and the roll that set it, the rolls that set and made a point, how often each
/// total came (the histogram), the different points made (BEACONS) and the Pass Line wins
/// (CAIRN), and whether it ended at a seven-out. Rolls are counted from the hand's first.
pub fn story(s: &crate::games::craps::Story) -> Json {
    let idx = |v: &[usize]| Json::Arr(v.iter().map(|i| Json::Int(*i as i64)).collect());
    Json::obj([
        (
            "rolls",
            Json::Arr(
                s.rolls
                    .iter()
                    .map(|d| {
                        Json::Arr(vec![Json::Int(i64::from(d[0])), Json::Int(i64::from(d[1]))])
                    })
                    .collect(),
            ),
        ),
        (
            "puck",
            s.puck.map_or(Json::Null, |p| Json::Int(i64::from(p))),
        ),
        (
            "pointAt",
            s.point_at.map_or(Json::Null, |i| Json::Int(i as i64)),
        ),
        ("set", idx(&s.set)),
        ("made", idx(&s.made)),
        (
            "totals",
            Json::obj((2..=12usize).map(|t| {
                (
                    [
                        "", "", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12",
                    ][t],
                    Json::Int(i64::from(s.totals[t])),
                )
            })),
        ),
        (
            "pointsMade",
            Json::Arr(
                crate::games::craps::POINTS
                    .iter()
                    .filter(|p| s.points_made & (1 << **p) != 0)
                    .map(|p| Json::Int(i64::from(*p)))
                    .collect(),
            ),
        ),
        ("passWins", Json::Int(i64::from(s.pass_wins))),
        ("sevenOut", Json::Bool(s.seven_out)),
    ])
}

/// A hand (`docs/build/HOUSE-API.md`, "Hands"): its number, account and game, when it began (the
/// block time and height its first book was accepted at: a bonus bet is taken only in that book,
/// before its first roll), its events, its open rounds, whether a choice of it waits for its seed,
/// whether it is over, when it is dropped with no round open, and for Ridge its story.
pub fn hand(h: &Hand) -> Json {
    let story = (h.game == games::CRAPS).then(|| {
        story(&crate::games::craps::story(&crate::games::craps::rolls_of(
            &h.events,
        )))
    });
    Json::obj([
        ("id", Json::Str(h.id.to_string())),
        ("account", Json::Str(hex(&h.account.0))),
        ("game", Json::Int(i64::from(h.game.0))),
        ("beganMs", Json::Str(h.began_ms.to_string())),
        ("beganHeight", Json::Str(h.began_height.to_string())),
        ("lastActiveMs", Json::Str(h.last_active_ms.to_string())),
        ("events", Json::Str(hex(&h.events))),
        ("throws", Json::Int(h.events.len() as i64)),
        (
            "rounds",
            Json::Arr(h.rounds.iter().map(|r| Json::Str(r.to_string())).collect()),
        ),
        ("rolling", Json::Bool(h.pending.is_some())),
        ("over", Json::Bool(h.over)),
        (
            "untilMs",
            h.until_ms.map_or(Json::Null, |t| Json::Str(t.to_string())),
        ),
        ("story", story.unwrap_or(Json::Null)),
    ])
}

/// A shared ladder's current window or climb.
pub fn ladder_cycle(cycle: &LadderCycle) -> Json {
    match cycle {
        LadderCycle::Waiting => Json::obj([("is", Json::Str("waiting".into()))]),
        LadderCycle::Open { until_ms, shared } => Json::obj([
            ("is", Json::Str("open".into())),
            ("untilMs", Json::Str(until_ms.to_string())),
            (
                "shared",
                shared.map_or(Json::Null, |id| Json::Str(id.to_string())),
            ),
        ]),
        LadderCycle::Climb { shared } => Json::obj([
            ("is", Json::Str("climb".into())),
            ("shared", Json::Str(shared.to_string())),
        ]),
    }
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
        Joining::Climb { target } => {
            let [t, v] = seed(&target);
            Json::obj([("is", Json::Str("climb".into())), t, v])
        }
        Joining::Ended { until_ms } => Json::obj([
            ("is", Json::Str("ended".into())),
            ("untilMs", Json::Str(until_ms.to_string())),
        ]),
    };
    Json::obj([
        ("id", Json::Str(s.id.to_string())),
        ("game", Json::Int(i64::from(s.game.0))),
        (
            "books",
            Json::Arr(s.books.iter().map(|b| Json::Str(b.to_string())).collect()),
        ),
        ("exposure", amount(s.exposure)),
        ("rung", Json::Int(i64::from(s.rung))),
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
        ("feed", amount(x.feed)),
        ("jackpot", amount(x.jackpot)),
        ("strike", strike(&x.strike)),
    ])
}

/// A round's strikes: one multiple per table of its game's tempers (1: not struck), or an empty
/// list for a round with no lightning.
fn strike(list: &[u32]) -> Json {
    Json::Arr(list.iter().map(|m| Json::Int(i64::from(*m))).collect())
}

/// A game's lightning tables (`docs/design/LIGHTNING.md`): each one's chance of a strike and its
/// multiples with their weights, by place; a bet's `temper` names its table.
pub fn tempers(g: &dyn crate::rules::Game) -> Json {
    Json::Arr(
        g.tempers()
            .iter()
            .map(|l| {
                Json::obj([
                    (
                        "chance",
                        Json::Arr(vec![
                            Json::Int(i64::from(l.chance.0)),
                            Json::Int(i64::from(l.chance.1)),
                        ]),
                    ),
                    (
                        "multiples",
                        Json::Arr(
                            l.multiples
                                .iter()
                                .map(|(m, w)| {
                                    Json::obj([
                                        ("multiple", Json::Int(i64::from(*m))),
                                        ("weight", Json::Int(i64::from(*w))),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                    ("largest", Json::Int(i64::from(l.largest()))),
                    ("mean", {
                        let f = l.mean();
                        Json::Str(format!("{}/{}", f.num, f.den))
                    }),
                ])
            })
            .collect(),
    )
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
/// parameters) under `rules_version = 1`. Prefer [`bank_at_version`] when `rules_version` is known.
pub fn bank(b: &HouseBank, p: &HouseParams) -> Json {
    bank_at_version(b, p, mine_kernel::state::INITIAL_RULES_VERSION)
}

/// Version-aware view of the house bank: capacity and `kMin` reflect the active `rules_version`.
pub fn bank_at_version(b: &HouseBank, p: &HouseParams, rules_version: u32) -> Json {
    let equity = b.cash.saturating_sub(b.queue_debt);
    let tier = if equity < p.tier2_from {
        1
    } else if equity < p.tier3_from {
        2
    } else {
        3
    };
    let eff_k_min = mine_kernel::house::effective_k_min_for_version(p, b, 0, rules_version);
    let capacity = equity.max(eff_k_min);
    Json::obj([
        ("cash", amount(b.cash)),
        ("equity", amount(equity)),
        ("tier", Json::Int(tier)),
        ("capacity", amount(capacity)),
        ("retained", amount(b.retained)),
        ("allocation", amount(b.allocation)),
        ("won", amount(b.won)),
        ("paid", amount(b.paid)),
        ("queueDebt", amount(b.queue_debt)),
        ("queueHead", Json::Str(b.queue_head.to_string())),
        ("queueTail", Json::Str(b.queue_tail.to_string())),
        (
            "queueLength",
            Json::Str(b.queue_tail.saturating_sub(b.queue_head).to_string()),
        ),
        ("openProfit", amount(b.open_profit)),
        ("reserved", amount(b.open_profit)),
        ("status", Json::Str(b.status.as_str().into())),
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
        ("kMin", amount(eff_k_min)),
        ("leastBook", amount(p.min_stake)),
        ("rulesVersion", Json::Int(i64::from(rules_version))),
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
    let (profit, long) = profit_per_unit(game, &e);
    let room = mine_kernel::house::headroom(k, game, long);
    let most = (room / profit.max(1)).min(games::MOST_STAKE);
    Some(most - most % QUANTUM)
}

/// What one unit of a bet can win at most, as profit, and whether it is a long shot: its best
/// pay, or with lightning its top return at its table's largest multiple less the unit
/// (`docs/design/LIGHTNING.md`, "The limits"). What a largest stake is worked out from.
pub fn profit_per_unit(game: GameId, e: &Entry) -> (u128, bool) {
    let struck = games::game(game).and_then(|g| {
        g.temper(e.kind)
            .and_then(|t| g.tempers().get(t))
            .map(|l| crate::rules::top_struck(e.pays, l))
    });
    match struck {
        Some(top) => (top - 1, top > mine_kernel::house::LONG_RETURN),
        None => (e.pays, e.pays + 1 > mine_kernel::house::LONG_RETURN),
    }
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

/// A Ridge (Craps) round on the table, replayed by the rules from its book and what it has shown
/// (a round leaf's `shown`, or a settled record's outcome without its last byte): the puck, the
/// rolls, every bet's fate, own point, odds, return and the rolls it worked, what the last event
/// did to each bet and the C it credited, and the choices the round takes now. `None` if the book
/// or an event is not one the round could have taken.
pub fn craps(list: &[Bet], events: &[u8]) -> Option<Json> {
    use crate::games::craps::{self, Fate, ODDS, PRESS, ROLL, SETTLE, TAKE};
    use mine_edge_rules::craps::Kind;
    let events = match events.split_last() {
        Some((&SETTLE, rest)) => rest,
        _ => events,
    };
    let t = craps::replay(list, events)?;
    let fate = |f: Fate| match f {
        Fate::Waiting => "waiting",
        Fate::Up => "up",
        Fate::Won => "won",
        Fate::Lost => "lost",
        Fate::Push => "push",
        Fate::Down => "down",
    };
    let kind = |k: Kind| match k {
        Kind::Win => "win",
        Kind::Loss => "loss",
        Kind::Push => "push",
        Kind::Travel => "travel",
        Kind::Unresolved | Kind::Off => "stays",
    };
    // C credited so far, step by step as the kernel sums it, and by the last event.
    let mut whole = 0u128;
    let mut rest = 0u128;
    for n in 1..=events.len() {
        let c = craps::replay(list, &events[..n])?;
        let (w, f) = round::cost_of(&c.charges)?;
        rest += f;
        whole += w + rest / round::SCALE;
        rest %= round::SCALE;
    }
    let (lw, lf) = round::cost_of(&t.charges)?;
    let lamps = t.lamps.iter().enumerate().map(|(i, l)| {
        let b = l.bet;
        let per = craps::per_roll(b);
        let odds_pays = l.point.filter(|_| b.line()).map(|p| {
            let (n, d) = mine_edge_rules::craps::odds_ratio(p, b.dark());
            Json::Str(format!("{n}:{d}"))
        });
        let bonus = match b {
            craps::Ridge::Bonus(_) => Json::obj([
                // What it has lit: the totals a roll landed on (LOW, HIGH, WHOLE) or the points
                // made (BEACONS); CAIRN's stones.
                (
                    "marks",
                    Json::Arr(
                        (2..=12)
                            .filter(|t| l.marks & (1 << t) != 0)
                            .map(|t| Json::Int(i64::from(t)))
                            .collect(),
                    ),
                ),
                ("stones", Json::Int(i64::from(l.stones))),
                ("at", Json::Int(i64::from(l.progress()))),
            ]),
            _ => Json::Null,
        };
        Json::obj([
            ("kind", Json::Int(list[i].kind as i64)),
            ("stake", amount(l.stake)),
            ("odds", amount(l.odds)),
            ("oddsPays", odds_pays.unwrap_or(Json::Null)),
            (
                "point",
                l.point.map_or(Json::Null, |p| Json::Int(i64::from(p))),
            ),
            ("fate", Json::Str(fate(l.fate).into())),
            ("back", amount(l.back)),
            // A YES PRESSING's first stake, what its presses kept aside (returned with it), and
            // how often it was pressed; `gross` is what it returns once decided.
            ("first", amount(l.first)),
            ("banked", amount(l.banked)),
            ("presses", Json::Int(i64::from(l.presses))),
            ("gross", amount(l.gross().unwrap_or(u128::MAX))),
            ("mayPress", Json::Bool(t.allows(PRESS + i as u8).is_ok())),
            ("rolls", Json::Int(i64::from(l.rolls))),
            (
                "last",
                l.last.map_or(Json::Null, |k| Json::Str(kind(k).into())),
            ),
            ("perRoll", per.map_or(Json::Null, |f| frac(f.num, f.den))),
            ("life", {
                let f = craps::life(b);
                frac(f.num, f.den)
            }),
            ("bonus", bonus),
            ("mayTake", Json::Bool(t.allows(TAKE + i as u8).is_ok())),
            ("mayOdds", Json::Bool(t.allows(ODDS + i as u8).is_ok())),
            // What the last roll credited for it, per unit: its life's C on a line contract's, a
            // bonus bet's or a one-roll bet's first working roll, its one-roll C on a YES, NO or
            // Hard way.
            ("lastEdge", {
                let worked = l.last.is_some() && events.last().is_some_and(|e| *e < 36);
                let e = if !worked {
                    None
                } else if b.standing() {
                    per
                } else {
                    (l.rolls == 1).then(|| craps::life(b))
                };
                e.map_or(Json::Null, |f| frac(f.num, f.den))
            }),
        ])
    });
    Some(Json::obj([
        (
            "puck",
            t.puck.map_or(Json::Null, |p| Json::Int(i64::from(p))),
        ),
        (
            "rolls",
            Json::Arr(
                t.rolls
                    .iter()
                    .map(|d| {
                        Json::Arr(vec![Json::Int(i64::from(d[0])), Json::Int(i64::from(d[1]))])
                    })
                    .collect(),
            ),
        ),
        (
            "lastIsRoll",
            Json::Bool(events.last().is_some_and(|e| *e < 36)),
        ),
        ("done", Json::Bool(t.done())),
        ("mayRoll", Json::Bool(t.allows(ROLL).is_ok())),
        // Whether a YES PRESSING that won on the latest roll may still be pressed.
        ("mayPress", Json::Bool(t.pressable())),
        // For a book that joined a hand, the hand's rolls before it joined (the first of
        // `rolls`); null for a book that opened its hand.
        (
            "joined",
            t.joined.map_or(Json::Null, |n| Json::Int(n as i64)),
        ),
        // The hand as this round has seen it: every roll from the hand's first.
        ("story", story(&t.story())),
        ("lamps", Json::Arr(lamps.collect())),
        ("lastCost", amount(lw)),
        ("lastCostFrac", amount(lf)),
        ("cost", amount(whole)),
        ("costFrac", amount(rest)),
        (
            "returned",
            amount(
                t.lamps
                    .iter()
                    .filter(|l| l.fate.decided())
                    .map(|l| l.back + l.banked)
                    .sum(),
            ),
        ),
    ]))
}

/// A Span (Blackjack) round replayed by the rules from its book and what it has shown (an open
/// round's `shown`, or a settled record's outcome with its [`END`](crate::games::span::END)):
/// the hands, the dealer's cards, the choices allowed now and what each adds to the stake, the
/// declared strategy's choice, and the true odds at the moment from the cards not shown (under
/// the peek's condition where it applies): each rank's chance as the next card, the chance it
/// fits under 21, and what standing or doubling now wins, pushes and loses. Chances are exact
/// `"n/d"` strings, or parts per million (`ppm`) where they sum several shoes.
pub fn span(list: &[Bet], shown: &[u8]) -> Option<Json> {
    use crate::draw::card_at;
    use crate::games::span::{self as s, Phase};
    let shown = match shown.split_last() {
        Some((&s::END, rest)) => rest,
        _ => shown,
    };
    let t = s::replay(list, shown)?;
    let card = |p: u16| {
        let c = card_at(u32::from(p));
        Json::obj([
            ("pos", Json::Int(i64::from(p))),
            ("rank", Json::Int(i64::from(c.rank))),
            ("suit", Json::Int(i64::from(c.suit))),
            ("value", Json::Int(i64::from(s::value_at(p)))),
        ])
    };
    let backs = t.hand_returns();
    let hands = t.hands.iter().enumerate().map(|(i, h)| {
        let (total, soft) = h.score();
        Json::obj([
            (
                "cards",
                Json::Arr(h.cards.iter().map(|p| card(*p)).collect()),
            ),
            ("total", Json::Int(i64::from(total))),
            ("soft", Json::Bool(soft)),
            ("doubled", Json::Bool(h.doubled)),
            ("fromSplit", Json::Bool(h.from_split)),
            ("stood", Json::Bool(h.stood)),
            ("natural", Json::Bool(h.natural())),
            ("stake", amount(h.stake(t.unit))),
            (
                "back",
                backs
                    .as_ref()
                    .and_then(|b| b.get(i))
                    .map_or(Json::Null, |b| amount(*b)),
            ),
        ])
    });
    let (dt, ds) = mine_edge_rules::blackjack::score(&t.dealer_values());
    let phase = match t.phase {
        Phase::Deal => "deal",
        Phase::Insurance => "insurance",
        Phase::Peek => "peek",
        Phase::Player => "player",
        Phase::DealerNext => "dealer-next",
        Phase::Dealer => "dealer",
        Phase::Over => "over",
    };
    let choices = t.choices().into_iter().map(|c| {
        Json::obj([
            ("choice", Json::Int(i64::from(c))),
            ("adds", amount(t.allows(c).unwrap_or(0))),
        ])
    });
    let advice = (t.phase == Phase::Player)
        .then(|| s::advice(&t))
        .flatten()
        .map_or(Json::Null, |p| {
            use mine_edge_rules::blackjack::Play;
            Json::Str(
                match p {
                    Play::Hit => "hit",
                    Play::Stand => "stand",
                    Play::Double => "double",
                    Play::Split => "split",
                }
                .into(),
            )
        });
    // The odds at a hand's choice.
    let odds = (t.phase == Phase::Player)
        .then(|| {
            let h = t.hands.get(t.turn)?;
            let up = t.up()?;
            let barred = t.barred();
            let (next, den) = s::next_card(&t);
            let hard: u8 = h.values().iter().sum();
            let ace = h.values().contains(&1);
            // A card fits if the hand's least total with it is 21 or less.
            let fits: u128 = (1..=13u8)
                .filter(|r| hard + mine_edge_rules::blackjack::value(*r) <= 21)
                .map(|r| next[usize::from(r - 1)])
                .sum();
            let counts = s::values_left(&t);
            let (total, _) = h.score();
            let (ends, all) = s::dealer_ends(&counts, up, barred)?;
            let mut win = ends[5];
            let mut push = 0u128;
            for (i, e) in ends[..5].iter().enumerate() {
                let d = 17 + i as u8;
                if d < total {
                    win += e;
                } else if d == total {
                    push += e;
                }
            }
            // Doubling: one card, each value at its chance, then standing; in parts per million,
            // summed from each card's exact chance and each stand's parts per billion.
            let double = (h.cards.len() == 2).then(|| -> Option<[u128; 3]> {
                let mut acc = [0u128; 3];
                for v in 1..=10u8 {
                    let p: u128 = (1..=13u8)
                        .filter(|r| mine_edge_rules::blackjack::value(*r) == v)
                        .map(|r| next[usize::from(r - 1)])
                        .sum();
                    if p == 0 {
                        continue;
                    }
                    let mut c = counts;
                    c[usize::from(v - 1)] -= 1;
                    let (t2, _) = mine_edge_rules::blackjack::total_of(hard + v, ace || v == 1);
                    let o = s::stand_ppb(&c, up, barred, t2)?;
                    for k in 0..3 {
                        acc[k] += p.checked_mul(o[k])? / den;
                    }
                }
                Some(acc.map(|x| (x + 500) / 1000))
            });
            Some(Json::obj([
                (
                    "next",
                    Json::Arr(next.iter().map(|n| Json::Str(n.to_string())).collect()),
                ),
                ("nextDen", Json::Str(den.to_string())),
                ("fits", frac(fits, den)),
                ("standWin", frac(win, all)),
                ("standPush", frac(push, all)),
                (
                    "double",
                    double.flatten().map_or(Json::Null, |d| {
                        Json::Arr(d.iter().map(|x| Json::Int(*x as i64)).collect())
                    }),
                ),
            ]))
        })
        .flatten();
    // Insurance at the offer: its exact C and the chance of the natural it pays on.
    let offer = t.offer.map(|(n, tens)| {
        let c = s::insurance_cost(tens, n);
        Json::obj([("natural", frac(tens, n)), ("cost", frac(c.num, c.den))])
    });
    // C credited so far: the stake's at acceptance, every double's and split's, insurance's.
    let raises = t.hands.iter().filter(|h| h.doubled).count() + t.hands.len() - 1;
    let main = s::cost_parts(t.unit)?;
    let mut whole = main.0 * (1 + raises as u128);
    let mut rest = main.1 * (1 + raises as u128);
    if t.insured {
        let (n, tens) = t.offer?;
        let c = s::insurance_cost(tens, n);
        let (w, f) = round::cost_of(&[crate::rules::Charge {
            amount: t.unit / 2,
            edge: c,
        }])?;
        whole += w;
        rest += f;
    }
    whole += rest / round::SCALE;
    rest %= round::SCALE;
    Some(Json::obj([
        ("phase", Json::Str(phase.into())),
        ("unit", amount(t.unit)),
        ("hands", Json::Arr(hands.collect())),
        ("turn", Json::Int(t.turn as i64)),
        (
            "dealer",
            Json::Arr(t.dealer.iter().map(|p| card(*p)).collect()),
        ),
        ("dealerTotal", Json::Int(i64::from(dt))),
        ("dealerSoft", Json::Bool(ds)),
        ("dealerNatural", Json::Bool(t.dealer_natural())),
        ("insured", Json::Bool(t.insured)),
        ("clear", Json::Bool(t.clear)),
        ("choices", Json::Arr(choices.collect())),
        ("advice", advice),
        ("odds", odds.unwrap_or(Json::Null)),
        ("offer", offer.unwrap_or(Json::Null)),
        ("staked", amount(t.staked())),
        ("returned", t.returns().map_or(Json::Null, amount)),
        ("cost", amount(whole)),
        ("costFrac", amount(rest)),
        (
            "costPerUnit",
            Json::Str(format!("{}/{}", s::COST_NUM, s::COST_DEN)),
        ),
    ]))
}

/// An Equinox (coin flip) round replayed from its book and what it has shown (an open round's
/// `shown`, or a settled record's outcome): the flips so far, each bet's face, rung, wins and fate
/// (`live`, `lost`, `reached`, `taken`), what it is worth now and what it would be worth ridden one
/// rung higher, the choices the round takes now, and the C credited so far (the bets' at
/// acceptance and every ride's), exactly. `None` for a round Equinox could not have played.
/// A round with no strike: [`equinox_struck`] with none.
pub fn equinox(list: &[Bet], shown: &[u8]) -> Option<Json> {
    equinox_struck(list, shown, &[])
}

/// [`equinox`] for a round with its strikes (the open round's or the record's `strike`): a struck
/// flip's lamp (`struck`) climbs the struck ladder, and its `worth`, `next` and `back` are the
/// strike's multiple times its ladder's, as the chain pays; its `rideEdge` and the round's `cost`
/// are priced at the multiple too. `strike` is that multiple, 1 for none.
pub fn equinox_struck(list: &[Bet], shown: &[u8], strikes: &[u32]) -> Option<Json> {
    use crate::games::equinox::{self as e, Fate};
    let shown = match shown.split_last() {
        Some((&e::END, rest)) => rest,
        _ => shown,
    };
    let (d, charges) = e::replay_struck(list, shown, strikes)?;
    let (cost, cost_frac) = round::cost_of(&charges)?;
    let m = u128::from(d.multiple);
    let lamps = d.lamps.iter().zip(list).map(|(l, b)| {
        // A struck lamp's every win is above its stake, so the strike multiplies it.
        let by = if l.struck { m } else { 1 };
        let worth = |stake: u128, k: u8| l.worth_at(k).map(|w| stake * w / 100 * by);
        let fate = match l.fate {
            Fate::Live => "live",
            Fate::Lost => "lost",
            Fate::Reached => "reached",
            Fate::Taken => "taken",
        };
        let opt = |v: Option<u128>| v.map_or(Json::Null, amount);
        Json::obj([
            ("kind", Json::Int(b.kind as i64)),
            ("stake", amount(l.stake)),
            ("face", Json::Int(i64::from(l.face))),
            ("target", Json::Int(i64::from(l.target))),
            ("wins", Json::Int(i64::from(l.wins))),
            ("fate", Json::Str(fate.into())),
            ("struck", Json::Bool(l.struck)),
            (
                "back",
                opt(l.back().map(|x| if x > l.stake { x * by } else { x })),
            ),
            (
                "worth",
                opt(if l.fate == Fate::Lost {
                    Some(0)
                } else {
                    worth(l.stake, l.wins)
                }),
            ),
            (
                "next",
                opt(if l.fate == Fate::Reached {
                    worth(l.stake, l.wins + 1)
                } else {
                    None
                }),
            ),
            (
                "rideEdge",
                if l.fate == Fate::Reached {
                    l.ride_edge_at(l.wins, d.multiple)
                        .map_or(Json::Null, |f| frac(f.num, f.den))
                } else {
                    Json::Null
                },
            ),
        ])
    });
    Some(Json::obj([
        (
            "flips",
            Json::Arr(d.flips.iter().map(|f| Json::Int(i64::from(*f))).collect()),
        ),
        ("waiting", Json::Bool(d.waiting())),
        ("rideDue", Json::Bool(d.ride_due)),
        ("done", Json::Bool(d.done())),
        ("strike", Json::Int(i64::from(d.multiple))),
        (
            "choices",
            Json::Arr(
                d.choices()
                    .iter()
                    .map(|c| Json::Int(i64::from(*c)))
                    .collect(),
            ),
        ),
        ("lamps", Json::Arr(lamps.collect())),
        (
            "returned",
            d.returns()
                .and_then(|r| {
                    round::strike_returns(
                        list,
                        &round::multiples(&e::Equinox, list, &[d.multiple]),
                        r,
                    )
                })
                .map_or(Json::Null, |r| amount(r.iter().sum())),
        ),
        ("cost", amount(cost)),
        ("costFrac", amount(cost_frac)),
    ]))
}

/// A game's ledger as stored (`ledger.rs`): all time, and the day `day`'s books, which count as
/// nothing on any other day.
pub fn game_ledger(g: &crate::ledger::GameLedger) -> Json {
    Json::obj([
        ("all", totals(&g.all)),
        ("day", Json::Str(g.day.to_string())),
        ("today", totals(&g.today)),
    ])
}

fn extreme(x: &crate::ledger::Extreme) -> Json {
    Json::obj([
        ("amount", amount(x.amount)),
        ("game", Json::Int(i64::from(x.game))),
    ])
}

/// The house's day across every game (`ledger.rs`): its books, won and paid, the accounts that
/// played and how many stand in each band of net result, the day's largest win and loss.
pub fn ledger_today(t: &crate::ledger::Today) -> Json {
    Json::obj([
        ("day", Json::Str(t.day.to_string())),
        ("books", totals(&t.books)),
        ("won", amount(t.won)),
        ("lost", amount(t.lost)),
        ("accounts", Json::Int(i64::from(t.accounts))),
        (
            "bands",
            Json::Arr(t.bands.iter().map(|b| Json::Int(i64::from(*b))).collect()),
        ),
        ("best", extreme(&t.best)),
        ("worst", extreme(&t.worst)),
        ("equity", amount(t.equity)),
    ])
}

/// The closes (`ledger.rs`): every closed day summed, and the last days as rows, oldest first.
pub fn ledger_closes(c: &crate::ledger::Closes) -> Json {
    Json::obj([
        ("days", Json::Str(c.days.to_string())),
        ("books", totals(&c.books)),
        ("won", amount(c.won)),
        ("lost", amount(c.lost)),
        ("holders", amount(c.holders)),
        ("house", amount(c.house)),
        ("retained", amount(c.retained)),
        (
            "rows",
            Json::Arr(
                c.rows
                    .iter()
                    .map(|x| {
                        Json::obj([
                            ("day", Json::Str(x.day.to_string())),
                            ("books", totals(&x.books)),
                            ("won", amount(x.won)),
                            ("lost", amount(x.lost)),
                            ("players", Json::Int(i64::from(x.players))),
                            ("equity", amount(x.equity)),
                            ("earnings", amount(x.earnings)),
                            ("house", amount(x.house)),
                            ("holders", amount(x.holders)),
                            ("retained", amount(x.retained)),
                            ("index", amount(x.index)),
                            ("eligible", amount(x.eligible)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// An account's EDGE by the day its books earned it (`ledger.rs`): all before the kept days, then
/// each day with play.
pub fn edge_days(e: &crate::ledger::EdgeDays) -> Json {
    Json::obj([
        ("before", amount(e.before)),
        (
            "days",
            Json::Arr(
                e.days
                    .iter()
                    .map(|(d, x)| {
                        Json::obj([("day", Json::Str(d.to_string())), ("edge", amount(*x))])
                    })
                    .collect(),
            ),
        ),
    ])
}
