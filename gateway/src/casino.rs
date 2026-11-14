//! The casino as the gateway serves it (`docs/build/HOUSE-API.md`, "Gateway reads"): the house
//! and an account's place in it, with the key of every leaf behind each figure so that a client
//! proves it (`read`); and two records no single leaf holds, kept from the blocks the gateway
//! saw: each daily close's split, and the two standing fairness tests (the draws against their
//! exact chances, EDGE issued against the house's real earnings). Those two are the gateway's own
//! count and say so; each block's effects are public, so anyone can recount them.

use crate::hub::num;
use mine_core::{hex, Json};
use mine_house::games::{DRAGON_TIGER, ROULETTE};
use mine_kernel::{AccountId, Effect, State};
use mine_node::exec::{self, Chain, Note};
use std::collections::VecDeque;
use std::sync::Mutex;

/// How many closes the gateway keeps.
pub const CLOSES_KEPT: usize = 120;

/// How many queue entries a `house` answer lists.
pub const QUEUE_LISTED: usize = 20;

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
}

fn amount(v: u128) -> Json {
    Json::from(v.to_string())
}

impl Casino {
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
                        .recent(account)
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
        Json::obj([
            ("t", Json::from("house")),
            ("height", num(k.height)),
            ("bank", mine_house::view::bank(&k.house, &p.house)),
            ("bankKey", Json::from(hex(&exec::house_bank_key()))),
            ("day", num(k.day)),
            ("dayMs", num(day_ms)),
            ("nextCloseMs", num(next_close_ms)),
            ("genesisMs", num(p.genesis_ms)),
            ("timeMs", num(k.time_ms)),
            ("queue", Json::Arr(queue.collect())),
            ("queued", num(k.house_queue.len())),
            ("games", Json::Arr(games.collect())),
            (
                "closes",
                Json::Arr(self.closes.lock().unwrap().iter().cloned().collect()),
            ),
            ("fairness", self.fairness()),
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
                        .recent(&who)
                        .iter()
                        .map(mine_house::view::record)
                        .collect(),
                ),
            ),
            (
                "recentKey",
                Json::from(hex(&exec::house_key(&mine_house::state::recent_key(&who)))),
            ),
        ])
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
