//! Two reads about the island that no proof covers, served as this gateway's own figures
//! (`docs/build/ISLAND.md`, section 3).
//!
//! - **`standing`**: how MINE and Embers are spread over the accounts of players. A light
//!   client cannot check a figure over every account from one proof, so a client shows this as
//!   a gateway's figure, places its own proven balance in it, and holds its totals to the
//!   proven supply. It takes no account and gives the same answer to everyone; it names no
//!   account; no bucket holds fewer than [`MIN_BUCKET`] accounts, and the last is open-ended,
//!   so no account's balance can be read from it.
//! - **`market`**: the forward's recent path, its bank's trades and its settlements, as this
//!   gateway saw them while it ran. The price now, the daily prices and the last settlement
//!   are in the forward's leaf, which a client proves.
//!
//! Neither can be used to make the gateway work: the standing is worked out at most once in
//! [`STANDING_EVERY`] whatever is asked, and the path is a fixed number of samples kept as
//! blocks arrive.
use crate::hub::num;
use mine_core::Json;
use mine_kernel::State;
use mine_node::app::Published;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The fewest accounts a bucket of the standing may hold. A smaller one is joined to the
/// bucket below it.
pub const MIN_BUCKET: u64 = 5;
/// How long a standing is served before it is worked out again.
pub const STANDING_EVERY: Duration = Duration::from_secs(30);
/// The least time between two samples of the pool's path, in the chain's milliseconds.
pub const SAMPLE_MS: u64 = 30_000;
/// The most samples kept: four hours at the least spacing.
pub const SAMPLES: usize = 480;

const WHOLE: u128 = 1_000_000_000_000_000_000;

/// The lower edges of the buckets, rising: anything above nothing, then 1, 2 and 5 times each
/// power of ten from `first` up to a billion whole units.
fn edges(first: u128) -> Vec<u128> {
    let mut out = vec![1];
    let mut decade = first;
    while decade <= 1_000_000_000 * WHOLE {
        out.extend([decade, 2 * decade, 5 * decade]);
        decade *= 10;
    }
    out
}

/// How `holdings` (every one above zero) are spread: the number of holders, what they hold
/// together, and `[lower edge, accounts]` for each bucket, rising. A bucket reaches from its
/// edge to the next bucket's; the last has no upper edge. Empty buckets are left out, and a
/// bucket of fewer than [`MIN_BUCKET`] accounts is joined to the one below, so with fewer than
/// that many holders there is one bucket, from the lowest edge, and no total.
pub fn spread(holdings: &[u128], first: u128) -> Json {
    let edges = edges(first);
    let mut counts = vec![0u64; edges.len()];
    let mut held = 0u128;
    for h in holdings {
        let at = edges.partition_point(|e| e <= h);
        counts[at.saturating_sub(1)] += 1;
        held = held.saturating_add(*h);
    }
    // From the top down, a bucket that is too small is carried into the one below it.
    let mut buckets: Vec<(u128, u64)> = Vec::new();
    let mut carried = 0u64;
    for (edge, count) in edges.iter().zip(&counts).rev() {
        let count = count + carried;
        if count >= MIN_BUCKET || (*edge == 1 && count > 0) {
            buckets.push((*edge, count));
            carried = 0;
        } else {
            carried = count;
        }
    }
    buckets.reverse();
    // The lowest bucket took what was left: if it is too small itself, it joins the next up.
    if buckets.len() > 1 && buckets[0].1 < MIN_BUCKET {
        let (_, low) = buckets.remove(0);
        buckets[0] = (1, buckets[0].1 + low);
    }
    let holders = holdings.len() as u64;
    Json::obj([
        ("holders", num(holders)),
        (
            "held",
            if holders >= MIN_BUCKET {
                Json::from(held.to_string())
            } else {
                Json::Null
            },
        ),
        (
            "buckets",
            Json::Arr(
                buckets
                    .iter()
                    .map(|(edge, count)| Json::arr([Json::from(edge.to_string()), num(*count)]))
                    .collect(),
            ),
        ),
    ])
}

/// The standing of a kernel state. An account's MINE is everything of its own: ordinary (mined
/// MINE among it), a grant's, staked and leaving a stake. The project's keys are not players and are
/// left out, as the kernel leaves them out of the Embers.
pub fn standing(s: &State) -> Json {
    let mut mine = Vec::new();
    let mut embers = Vec::new();
    let (mut players, mut stakers, mut staked) = (0u64, 0u64, 0u128);
    for (id, a) in &s.accounts {
        if s.is_project_key(id) {
            continue;
        }
        players += 1;
        let stake = s.stakes.get(id).copied().unwrap_or_default();
        let ve_mine = s
            .ve_locks
            .get(&(mine_kernel::StakeToken::Mine, *id))
            .map_or(0, |l| l.amount);
        let staked_total = stake.staked.saturating_add(ve_mine);
        if staked_total > 0 {
            stakers += 1;
            staked = staked.saturating_add(staked_total);
        }
        let all = [a.mine, a.bound, stake.staked, stake.leaving, ve_mine]
            .iter()
            .fold(0u128, |sum, v| sum.saturating_add(*v));
        if all > 0 {
            mine.push(all);
        }
        if a.embers > 0 {
            embers.push(a.embers);
        }
    }
    Json::obj([
        ("t", Json::from("standing")),
        ("height", num(s.height)),
        ("timeMs", num(s.time_ms)),
        ("players", num(players)),
        ("minBucket", num(MIN_BUCKET)),
        ("mine", spread(&mine, WHOLE)),
        ("embers", spread(&embers, WHOLE / 1000)),
        (
            "staking",
            Json::obj([
                ("stakers", num(stakers)),
                (
                    "staked",
                    if stakers >= MIN_BUCKET {
                        Json::from(staked.to_string())
                    } else {
                        Json::Null
                    },
                ),
            ]),
        ),
    ])
}

/// A trade of the forward's bank, as the difference in what it held across the block it
/// traded in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BankTrade {
    time_ms: u64,
    height: u64,
    /// Whether it bought Buy shares; otherwise Sell shares.
    bought_buy: bool,
    /// The MINE it posted, fee included, less what pairs gave back at once.
    mine: u128,
    busy: bool,
}

/// How many of the bank's trades and of the settlements seen are kept.
const KEPT: usize = 48;

#[derive(Default)]
struct Path {
    /// `(time, height, the contract, the price the pool showed)`, oldest first.
    samples: VecDeque<(u64, u64, u32, u128)>,
    /// The bank as of the last block seen: its shares each side, its MINE, and the height it
    /// last traded at.
    bank: Option<(u128, u128, u128, u64)>,
    trades: VecDeque<BankTrade>,
    /// The contract as of the last block seen, and the settlements since this gateway began:
    /// `(time, height, the contract, its settlement price)`.
    contract: Option<(u32, bool)>,
    settled: VecDeque<(u64, u64, u32, u128)>,
}

/// What the gateway keeps for the two reads.
#[derive(Default)]
pub struct Island {
    standing: Mutex<Option<(Instant, Arc<Json>)>>,
    path: Mutex<Path>,
}

impl Island {
    /// A block is final: sample the forward's price if it moved and the last sample is old
    /// enough, note the bank's trade if this is the block it traded in, and note a settlement.
    pub fn observe(&self, published: &Published) {
        let k = &published.chain.kernel;
        let f = &k.forward;
        let mut path = self.path.lock().unwrap();
        let price = k.forward_price();
        let fresh = match path.samples.back() {
            None => true,
            Some((at, _, contract, was)) => {
                *contract != f.contract
                    || (*was != price && k.time_ms >= at.saturating_add(SAMPLE_MS))
            }
        };
        if fresh && f.contract != 0 {
            if path.samples.len() >= SAMPLES {
                path.samples.pop_front();
            }
            path.samples
                .push_back((k.time_ms, k.height, f.contract, price));
        }
        let now = (f.bank.buy, f.bank.sell, f.bank.mine, f.bank.traded);
        if let Some((buy, sell, mine, traded)) = path.bank {
            if traded != now.3 {
                // Its net position rose toward Buy, or toward Sell.
                let bought_buy = now.0 + sell > buy + now.1;
                if path.trades.len() >= KEPT {
                    path.trades.pop_front();
                }
                path.trades.push_back(BankTrade {
                    time_ms: k.time_ms,
                    height: k.height,
                    bought_buy,
                    mine: now.2.abs_diff(mine),
                    busy: f.bank.busy,
                });
            }
        }
        path.bank = Some(now);
        let contract = (f.contract, f.open);
        if path.contract.is_some_and(|was| was != contract) && f.last_price > 0 {
            if path.settled.len() >= KEPT {
                path.settled.pop_front();
            }
            let settled = f.contract - u32::from(f.open);
            path.settled
                .push_back((k.time_ms, k.height, settled, f.last_price));
        }
        path.contract = Some(contract);
    }

    /// The standing, worked out at most once in [`STANDING_EVERY`].
    pub fn standing(&self, s: &State, now: Instant) -> Json {
        let mut cached = self.standing.lock().unwrap();
        if let Some((at, json)) = cached.as_ref() {
            if now.duration_since(*at) < STANDING_EVERY {
                return (**json).clone();
            }
        }
        let json = Arc::new(standing(s));
        *cached = Some((now, json.clone()));
        (*json).clone()
    }

    /// The forward's recent path, the bank's trades and the settlements, as this gateway saw
    /// them. A price is in 10^-12 USDC for one MINE.
    pub fn market(&self, s: &State) -> Json {
        let path = self.path.lock().unwrap();
        let samples = path.samples.iter().map(|(at, height, contract, price)| {
            Json::arr([
                num(*at),
                num(*height),
                num(u64::from(*contract)),
                Json::from(price.to_string()),
            ])
        });
        let trade = |t: &BankTrade| {
            Json::obj([
                ("timeMs", num(t.time_ms)),
                ("height", num(t.height)),
                (
                    "side",
                    Json::from(if t.bought_buy { "buy" } else { "sell" }),
                ),
                ("mine", Json::from(t.mine.to_string())),
                ("busy", Json::Bool(t.busy)),
            ])
        };
        let settled = path.settled.iter().map(|(at, height, contract, price)| {
            Json::arr([
                num(*at),
                num(*height),
                num(u64::from(*contract)),
                Json::from(price.to_string()),
            ])
        });
        Json::obj([
            ("t", Json::from("market")),
            ("height", num(s.height)),
            ("timeMs", num(s.time_ms)),
            ("path", Json::Arr(samples.collect())),
            ("bankTrade", path.trades.back().map_or(Json::Null, trade)),
            (
                "bankTrades",
                Json::Arr(path.trades.iter().map(trade).collect()),
            ),
            ("settled", Json::Arr(settled.collect())),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buckets(json: &Json) -> Vec<(u128, i64)> {
        json.get("buckets")
            .and_then(Json::as_arr)
            .unwrap()
            .iter()
            .map(|b| {
                let b = b.as_arr().unwrap();
                (
                    b[0].as_str().unwrap().parse().unwrap(),
                    b[1].as_int().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn no_bucket_names_fewer_than_five_accounts_and_the_top_is_open() {
        // Six small holders, three in the middle, and one whale.
        let mut holdings: Vec<u128> = vec![WHOLE / 2; 6];
        holdings.extend([30 * WHOLE, 31 * WHOLE, 60 * WHOLE]);
        holdings.push(900_000 * WHOLE);
        let json = spread(&holdings, WHOLE);
        assert_eq!(json.get("holders").and_then(Json::as_int), Some(10));
        let b = buckets(&json);
        // The whale and the middle three are too few to stand alone: they are carried down
        // into the bucket of the six, which is the only one left.
        assert_eq!(b, vec![(1, 10)]);
        assert!(b.iter().all(|(_, n)| *n >= MIN_BUCKET as i64));
        // Every account is counted once.
        assert_eq!(b.iter().map(|(_, n)| n).sum::<i64>(), 10);
        // With five in the middle the middle stands, and still takes the whale in: its lower
        // edge is the only figure, so the whale's balance is not one.
        holdings.extend([22 * WHOLE, 45 * WHOLE]);
        let b = buckets(&spread(&holdings, WHOLE));
        assert_eq!(b, vec![(1, 6), (20 * WHOLE, 6)]);
    }

    #[test]
    fn fewer_than_five_holders_have_one_bucket_and_no_total() {
        let json = spread(&[3 * WHOLE, 7_000 * WHOLE], WHOLE);
        assert_eq!(buckets(&json), vec![(1, 2)]);
        assert!(json.get("held").unwrap().is_null());
        let none = spread(&[], WHOLE);
        assert_eq!(buckets(&none), vec![]);
        assert_eq!(none.get("holders").and_then(Json::as_int), Some(0));
    }

    #[test]
    fn a_small_lowest_bucket_joins_the_one_above_it() {
        let mut holdings = vec![WHOLE / 2; 2];
        holdings.extend(vec![3 * WHOLE; 7]);
        assert_eq!(buckets(&spread(&holdings, WHOLE)), vec![(1, 9)]);
    }
}
