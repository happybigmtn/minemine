//! The casino as the gateway serves it (`docs/build/HOUSE-API.md`, "Gateway reads"): the house
//! and an account's place in it, with the key of every leaf behind each figure so that a client
//! proves it (`read`); and two records no single leaf holds, kept from the blocks the gateway
//! saw: each daily close's split, and the two standing fairness tests (the draws against their
//! exact chances, EDGE issued against the house's real earnings). Those two are the gateway's own
//! count and say so; each block's effects are public, so anyone can recount them.

use crate::hub::num;
use mine_core::{hex, Json};
use mine_house::games::{DRAGON_TIGER, ROULETTE};
use mine_house::HouseEvent;
use mine_kernel::{AccountId, Effect, GameId, State, TxBody};
use mine_node::app::Published;
use mine_node::exec::{self, Chain, Note};
use mine_node::types::Call;
use std::collections::VecDeque;
use std::sync::Mutex;

/// How many closes the gateway keeps.
pub const CLOSES_KEPT: usize = 120;

/// How many queue entries a `house` answer lists.
pub const QUEUE_LISTED: usize = 20;

/// How many presence events the gateway keeps, across every game.
pub const PRESENCE_KEPT: usize = 512;

/// The presence events of a block (`docs/build/HOUSE-API.md`, "The social layer"): books accepted
/// and settled, gifts of glow, tips tagged with a casino game and jackpots won, each with its
/// game and account and never an amount. What the wisps are drawn from.
pub fn presence_events(p: &Published) -> Vec<Json> {
    let height = p.block.height;
    let event = |game: GameId, is: &str, account: &AccountId, to: Option<&AccountId>| {
        let mut pairs = vec![
            ("height", num(height)),
            ("game", num(game.0)),
            ("is", Json::from(is)),
            ("account", Json::from(hex(&account.0))),
        ];
        if let Some(to) = to {
            pairs.push(("to", Json::from(hex(&to.0))));
        }
        Json::obj(pairs)
    };
    // The Hearth's own acts are kindness, not a table's: they carry no game, so a game's read
    // never shows them and the all-games read does (`docs/build/SOCIAL-LAYER.md`).
    let hearth = |is: &str, account: &AccountId| {
        Json::obj([
            ("height", num(height)),
            ("is", Json::from(is)),
            ("account", Json::from(hex(&account.0))),
        ])
    };
    let mut out = Vec::new();
    for e in &p.chain.houses.events {
        match e {
            HouseEvent::Opened { account, game, .. } => {
                out.push(event(*game, "accepted", account, None))
            }
            HouseEvent::Settled { account, game, .. } => {
                out.push(event(*game, "settled", account, None))
            }
            HouseEvent::Glowed { from, to, game } => out.push(event(*game, "glow", from, Some(to))),
            HouseEvent::Stepped { .. }
            | HouseEvent::Returned { .. }
            | HouseEvent::HandFinished { .. } => {}
        }
    }
    for n in &p.outcome.notes {
        if let Note::Kernel(Effect::Jackpot {
            game, account, won, ..
        }) = n
        {
            if *won > 0 {
                out.push(event(*game, "jackpot", account, None));
            }
        }
        // The Hearth: a gift given or taken, light left for the close, light shared at it.
        let kind = match n {
            Note::Kernel(Effect::HearthGiven { account, .. }) => Some(("given", account)),
            Note::Kernel(Effect::HearthTaken { account, .. }) => Some(("taken", account)),
            Note::Kernel(Effect::HearthLeft { account, .. }) => Some(("left", account)),
            Note::Kernel(Effect::HearthShared { account, .. }) => Some(("shared", account)),
            _ => None,
        };
        if let Some((is, account)) = kind {
            out.push(hearth(is, account));
        }
    }
    // A tip at a casino game: a transfer of MINE that landed with the game's tag.
    for (tx, r) in p.block.txs.iter().zip(&p.outcome.receipts) {
        if let (
            true,
            Call::Kernel(TxBody::Transfer {
                to,
                asset: mine_kernel::Asset::Mine,
                tag,
                ..
            }),
        ) = (r.ok, &tx.call)
        {
            if let Some(game) = mine_house::state::tip_game(*tag) {
                out.push(event(game, "tip", &AccountId(tx.signer), Some(to)));
            }
        }
    }
    out
}

/// The fairness tallies.
#[derive(Clone, Debug)]
struct Tally {
    since: Option<u64>,
    pockets: [u64; 38],
    /// Dragon higher, Tiger higher, a tie of two suits, of one suit.
    deals: [u64; 4],
    /// EDGE issued, whole units: the house's expected earnings.
    edge: u128,
    /// Stakes the house kept less profit it owed: its real earnings, signed.
    earned: i128,
    books: u64,
}

impl Default for Tally {
    fn default() -> Tally {
        Tally {
            since: None,
            pockets: [0; 38],
            deals: [0; 4],
            edge: 0,
            earned: 0,
            books: 0,
        }
    }
}

/// What the gateway keeps for the `house` read.
#[derive(Default)]
pub struct Casino {
    closes: Mutex<VecDeque<Json>>,
    tally: Mutex<Tally>,
    presence: Mutex<VecDeque<Json>>,
}

fn amount(v: u128) -> Json {
    Json::from(v.to_string())
}

impl Casino {
    /// A block is final: keep its presence events.
    pub fn observe_presence(&self, p: &Published) {
        let mut kept = self.presence.lock().unwrap();
        for e in presence_events(p) {
            kept.push_front(e);
        }
        kept.truncate(PRESENCE_KEPT);
    }

    /// The `presence` read: who is present at a casino game now (an account with a book accepted
    /// or settled there in the last `PRESENT_MS`, by the casino layer's leaf, with its key) and
    /// the game's latest presence events, newest first. `game` None asks every game at once —
    /// the social layer's feed — and the Hearth's acts, which name no game. No amount.
    pub fn presence(&self, chain: &Chain, game: Option<GameId>) -> Json {
        let now = chain.kernel.time_ms;
        let here = game.map_or_else(Vec::new, |game| {
            chain
                .houses
                .present_at(game, now)
                .into_iter()
                .map(|(a, p)| {
                    Json::obj([
                        ("account", Json::from(hex(&a.0))),
                        ("acceptedHeight", num(p.accepted_height)),
                        ("settledHeight", num(p.settled_height)),
                        ("seenMs", Json::from(p.seen_ms.to_string())),
                        (
                            "key",
                            Json::from(hex(&exec::house_key(&mine_house::state::presence_key(&a)))),
                        ),
                    ])
                })
                .collect()
        });
        let recent = self
            .presence
            .lock()
            .unwrap()
            .iter()
            .filter(|e| {
                game.is_none_or(|g| e.get("game").and_then(Json::as_int) == Some(i64::from(g.0)))
            })
            .take(64)
            .cloned()
            .collect();
        Json::obj([
            ("t", Json::from("presence")),
            ("height", num(chain.kernel.height)),
            ("timeMs", Json::from(now.to_string())),
            (
                "game",
                game.map_or(Json::Null, |g| num(g.0)),
            ),
            ("presentMs", Json::from(mine_house::state::PRESENT_MS.to_string())),
            ("present", Json::Arr(here)),
            ("recent", Json::Arr(recent)),
            ("source", Json::from("present: the casino layer's leaves; recent: the gateway's count of the blocks it saw")),
        ])
    }

    /// The `jackpot` read: a game's pool with its key, and the exact chance a book of `stake`
    /// would win it now.
    pub fn jackpot(&self, chain: &Chain, game: GameId, stake: Option<u128>) -> Json {
        let pool = chain
            .kernel
            .house_pools
            .get(&game)
            .map_or(Json::Null, |p| mine_house::view::pool(game, p, stake));
        Json::obj([
            ("t", Json::from("jackpot")),
            ("height", num(chain.kernel.height)),
            ("game", num(game.0)),
            ("pool", pool),
            ("key", Json::from(hex(&exec::jackpot_key(game)))),
        ])
    }

    /// A block is final: keep its closes and count its settled books.
    pub fn observe(&self, chain: &Chain, notes: &[Note]) {
        let mut closes = self.closes.lock().unwrap();
        let mut t = self.tally.lock().unwrap();
        for note in notes {
            let Note::Kernel(effect) = note else { continue };
            match effect {
                Effect::HouseClosed {
                    day,
                    equity,
                    earnings,
                    house,
                    stakers,
                    holders,
                    retained,
                    step,
                    supply,
                } => {
                    closes.push_front(Json::obj([
                        ("day", num(*day)),
                        ("height", num(chain.kernel.height)),
                        ("equity", amount(*equity)),
                        ("earnings", amount(*earnings)),
                        ("house", amount(*house)),
                        ("stakers", amount(*stakers)),
                        ("holders", amount(*holders)),
                        ("retained", amount(*retained)),
                        ("indexStep", amount(*step)),
                        ("eligibleEdge", amount(*supply)),
                    ]));
                    closes.truncate(CLOSES_KEPT);
                }
                Effect::HouseSettled {
                    round,
                    account,
                    game,
                    stake,
                    returned,
                    edge,
                    ..
                } => {
                    t.since.get_or_insert(chain.kernel.height);
                    t.books += 1;
                    t.edge += edge;
                    t.earned += *stake as i128 - *returned as i128;
                    let outcome = chain
                        .houses
                        .settled_records(account)
                        .iter()
                        .find(|r| r.id == *round)
                        .map(|r| r.outcome.clone());
                    match (*game, outcome.as_deref()) {
                        (ROULETTE, Some([p])) if *p < 38 => t.pockets[*p as usize] += 1,
                        (DRAGON_TIGER, Some([dr, ds, tr, ts])) => {
                            let class = match dr.cmp(tr) {
                                std::cmp::Ordering::Greater => 0,
                                std::cmp::Ordering::Less => 1,
                                _ if ds == ts => 3,
                                _ => 2,
                            };
                            t.deals[class] += 1;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// The `house` read: the house's figures, the leaves that prove them, the first of the queue,
    /// the largest stake of every bet now, the last closes and the fairness tests.
    pub fn answer(&self, chain: &Chain) -> Json {
        let k = &chain.kernel;
        let p = &k.params;
        let day_ms = p.day_epochs * p.epoch_ms;
        let next_close_ms = p.genesis_ms + (k.day + 1) * day_ms;
        let head = k.house.queue_head;
        let queue = k
            .house_queue
            .iter()
            .take(QUEUE_LISTED)
            .map(|(entry, q)| mine_house::view::queued(*entry, q, head));
        let games = mine_house::GAMES.iter().map(|g| {
            let mut limits = mine_house::view::limits(k, *g);
            if let Json::Obj(fields) = &mut limits {
                fields.insert(
                    "exposureKey".into(),
                    Json::from(hex(&exec::house_exposure_key(*g))),
                );
            }
            limits
        });
        let next_to_pay = k
            .house_queue
            .get(&head)
            .map_or(Json::Null, |q| mine_house::view::queued(head, q, head));
        Json::obj([
            ("t", Json::from("house")),
            ("height", num(k.height)),
            ("rulesVersion", num(k.rules_version)),
            ("accrualBps", num(mine_kernel::house::current_accrual_bps(k))),
            (
                "bank",
                mine_house::view::bank_at_version(&k.house, &p.house, k.rules_version),
            ),
            ("bankKey", Json::from(hex(&exec::house_bank_key()))),
            ("day", num(k.day)),
            ("dayMs", num(day_ms)),
            ("nextCloseMs", num(next_close_ms)),
            ("genesisMs", num(p.genesis_ms)),
            ("timeMs", num(k.time_ms)),
            ("queue", Json::Arr(queue.collect())),
            ("queued", num(k.house_queue.len())),
            ("nextToPay", next_to_pay),
            ("games", Json::Arr(games.collect())),
            (
                "closes",
                Json::Arr(self.closes.lock().unwrap().iter().cloned().collect()),
            ),
            ("fairness", self.fairness()),
            (
                "pools",
                Json::Arr(
                    k.house_pools
                        .iter()
                        .map(|(g, pool)| {
                            let mut j = mine_house::view::pool(*g, pool, None);
                            if let Json::Obj(fields) = &mut j {
                                fields
                                    .insert("key".into(), Json::from(hex(&exec::jackpot_key(*g))));
                            }
                            j
                        })
                        .collect(),
                ),
            ),
            ("hearth", mine_house::view::hearth(&k.hearth)),
            ("hearthKey", Json::from(hex(&exec::hearth_key()))),
        ])
    }

    /// The `houseAccount` read: an account's EDGE settled to the last close, its places in the
    /// queue and its totals, with the keys to prove each.
    pub fn account(&self, chain: &Chain, who: AccountId) -> Json {
        let k = &chain.kernel;
        let edge = mine_kernel::house::edge_of(k, &who);
        let mut days: Vec<u64> = k
            .house_edge
            .get(&who)
            .map(|a| a.pending.iter().flat_map(|(d, _)| [*d, d + 1]).collect())
            .unwrap_or_default();
        days.sort_unstable();
        days.dedup();
        let head = k.house.queue_head;
        let waiting = k
            .house_queue
            .iter()
            .filter(|(_, q)| q.account == who)
            .map(|(entry, q)| {
                let mut j = mine_house::view::queued(*entry, q, head);
                if let Json::Obj(fields) = &mut j {
                    fields.insert(
                        "key".into(),
                        Json::from(hex(&exec::house_queue_key(*entry))),
                    );
                }
                j
            });
        let totals = mine_house::GAMES.iter().map(|g| {
            Json::obj([
                ("game", num(g.0)),
                (
                    "totals",
                    mine_house::view::totals(&chain.houses.totals(&who, *g)),
                ),
                (
                    "key",
                    Json::from(hex(&exec::house_key(&mine_house::state::totals_key(
                        &who, *g,
                    )))),
                ),
            ])
        });
        Json::obj([
            ("t", Json::from("houseAccount")),
            ("height", num(k.height)),
            ("account", Json::from(hex(&who.0))),
            ("edge", mine_house::view::edge(&edge)),
            ("edgeKey", Json::from(hex(&exec::edge_key(&who)))),
            ("closeDays", Json::Arr(days.into_iter().map(num).collect())),
            ("waiting", Json::Arr(waiting.collect())),
            ("totals", Json::Arr(totals.collect())),
            (
                "recent",
                Json::Arr(
                    chain
                        .houses
                        .settled_records(&who)
                        .iter()
                        .map(mine_house::view::record)
                        .collect(),
                ),
            ),
            (
                "recentKey",
                Json::from(hex(&exec::house_key(&mine_house::state::recent_key(&who)))),
            ),
            // The account's casino day: its net against the house and the C it paid since the last
            // close, and what it may take from the Hearth now.
            (
                "day",
                mine_house::view::day(&mine_kernel::hearth::today(k, &who)),
            ),
            ("dayKey", Json::from(hex(&exec::day_key(&who)))),
            (
                "hearthDue",
                Json::from(
                    mine_kernel::hearth::due(&mine_kernel::hearth::today(k, &who))
                        .min(k.hearth.balance)
                        .to_string(),
                ),
            ),
            (
                "presence",
                chain
                    .houses
                    .presence(&who)
                    .map_or(Json::Null, |p| mine_house::view::presence(&p)),
            ),
            (
                "presenceKey",
                Json::from(hex(&exec::house_key(&mine_house::state::presence_key(
                    &who,
                )))),
            ),
            ("glow", mine_house::view::inbox(chain.houses.inbox(&who))),
            (
                "glowKey",
                Json::from(hex(&exec::house_key(&mine_house::state::inbox_key(&who)))),
            ),
        ])
    }

    /// The `holders` read (the owner's direction of 2026-11-15, past G13's "no ranking"): EDGE
    /// holders ranked by the EDGE they own (eligible and pending, settled to the last close), the
    /// first `top`, and for `who` its place now, its place by eligible EDGE alone (where it stood at
    /// the last close), its percentile, and the EDGE to the next place up. This gateway's word: each
    /// holder's EDGE can be proven from its `edgeKey`, but the order of all of them cannot.
    pub fn holders(&self, chain: &Chain, who: Option<AccountId>, top: usize) -> Json {
        let k = &chain.kernel;
        let mut all: Vec<(AccountId, u128, u128)> = k
            .house_edge
            .keys()
            .map(|a| {
                let e = mine_kernel::house::edge_of(k, a);
                let pending = e
                    .pending
                    .iter()
                    .map(|(_, u)| *u)
                    .fold(0u128, u128::saturating_add);
                (*a, e.eligible.saturating_add(pending), e.eligible)
            })
            .filter(|(_, owned, _)| *owned > 0)
            .collect();
        // The most EDGE first; ties by account, so the order is the same for every reader.
        all.sort_by(|x, y| y.1.cmp(&x.1).then(x.0 .0.cmp(&y.0 .0)));
        let row = |(i, (a, owned, eligible)): (usize, &(AccountId, u128, u128))| {
            Json::obj([
                ("rank", num(i as u64 + 1)),
                ("account", Json::from(hex(&a.0))),
                ("edge", amount(*owned)),
                ("eligible", amount(*eligible)),
                ("edgeKey", Json::from(hex(&exec::edge_key(a)))),
            ])
        };
        let mut out = vec![
            ("t", Json::from("holders")),
            ("height", num(k.height)),
            ("holders", num(all.len() as u64)),
            (
                "top",
                Json::Arr(all.iter().take(top).enumerate().map(row).collect()),
            ),
        ];
        if let Some(who) = who {
            let mine = all.iter().position(|(a, _, _)| *a == who);
            let you = match mine {
                None => Json::Null,
                Some(i) => {
                    let (_, owned, eligible) = all[i];
                    // Where it stood by eligible EDGE alone: the order at the last close.
                    let then = 1 + all
                        .iter()
                        .filter(|(a, _, e)| {
                            *e > eligible || (*e == eligible && *e > 0 && a.0 < who.0)
                        })
                        .count();
                    let next =
                        (i > 0).then(|| all[i - 1].1.saturating_sub(owned).saturating_add(1));
                    Json::obj([
                        ("rank", num(i as u64 + 1)),
                        (
                            "rankAtClose",
                            if eligible == 0 {
                                Json::Null
                            } else {
                                num(then as u64)
                            },
                        ),
                        ("edge", amount(owned)),
                        ("eligible", amount(eligible)),
                        // Holders with less EDGE, out of all of them, in basis points.
                        (
                            "aheadOfBps",
                            num(((all.len() - 1 - i) as u64 * 10_000) / all.len().max(1) as u64),
                        ),
                        ("toNext", next.map_or(Json::Null, amount)),
                    ])
                }
            };
            out.push(("you", you));
        }
        Json::obj(out)
    }

    /// The two standing tests: Pearson's statistic of the draws against their exact chances, and
    /// EDGE issued (the house's expected earnings) against what it really earned.
    fn fairness(&self) -> Json {
        let t = self.tally.lock().unwrap().clone();
        let chi = |observed: &[u64], weights: &[u64]| -> (f64, usize) {
            let n: u64 = observed.iter().sum();
            let w: u64 = weights.iter().sum();
            if n == 0 {
                return (0.0, observed.len() - 1);
            }
            let x = observed
                .iter()
                .zip(weights)
                .map(|(o, wt)| {
                    let e = n as f64 * *wt as f64 / w as f64;
                    (*o as f64 - e).powi(2) / e
                })
                .sum();
            (x, observed.len() - 1)
        };
        let (rx, rdf) = chi(&t.pockets, &[1; 38]);
        let (dx, ddf) = chi(&t.deals, &[192, 192, 24, 7]);
        Json::obj([
            (
                "source",
                Json::from("the gateway's count of the blocks it saw"),
            ),
            ("since", t.since.map_or(Json::Null, num)),
            ("books", num(t.books)),
            (
                "roulette",
                Json::obj([
                    ("spins", num(t.pockets.iter().sum::<u64>())),
                    ("chiSquare", Json::from(format!("{rx:.3}"))),
                    ("degrees", num(rdf)),
                    // The 0.1% critical value: a fair wheel passes 999 times in 1,000.
                    ("critical", Json::from("69.35")),
                    (
                        "pockets",
                        Json::Arr(t.pockets.iter().map(|c| num(*c)).collect()),
                    ),
                ]),
            ),
            (
                "dragonTiger",
                Json::obj([
                    ("deals", num(t.deals.iter().sum::<u64>())),
                    ("chiSquare", Json::from(format!("{dx:.3}"))),
                    ("degrees", num(ddf)),
                    ("critical", Json::from("16.27")),
                    (
                        "classes",
                        Json::Arr(t.deals.iter().map(|c| num(*c)).collect()),
                    ),
                ]),
            ),
            (
                "edge",
                Json::obj([
                    ("issued", amount(t.edge)),
                    ("earned", Json::from(t.earned.to_string())),
                ]),
            ),
        ])
    }
}

/// The island's total EDGE, issued and eligible: shown in place of any ranking of holders (G13).
pub fn island_edge(s: &State) -> Json {
    Json::obj([
        ("issued", amount(s.house.issued)),
        ("eligible", amount(s.house.supply)),
    ])
}
