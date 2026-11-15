//! The casino as a page calls it (`docs/build/HOUSE-API.md`, "The page"): signed books and
//! claims, and proven reads of the house, an account's EDGE, the queue and the closes, decoded by
//! the same Rust the chain runs. The catalogue, a book's quote and a round's settlement are the
//! vendored engine's (`mine-house`), run here so that the page holds no copy of a casino rule.
//!
//! Text in, JSON as text out. A proven read answers `{"status":"proven","height":…,"leaf":…}`,
//! `later`, `stale` or `bad`, as every proven read of the page does.
use super::{key, signed, Page};
use crate::session::mining::Read;
use mine_core::{hex, parse_hex, Json};
use mine_house::{view, Bet};
use mine_kernel::{AccountId, GameId, HouseParams};
use mine_node::{exec, kcodec};
use std::collections::BTreeMap;

fn bets_of(text: &str) -> Result<Vec<Bet>, String> {
    let list = Json::parse(text).map_err(|_| "the bets are not JSON".to_string())?;
    list.as_arr()
        .ok_or_else(|| "the bets are not a list".to_string())?
        .iter()
        .map(|b| {
            let kind = b
                .get("kind")
                .and_then(Json::as_int)
                .filter(|k| *k >= 0)
                .ok_or_else(|| "a bet has no kind".to_string())? as u64;
            let amount = b
                .get("amount")
                .and_then(Json::as_str)
                .and_then(|a| a.parse().ok())
                .ok_or_else(|| "a bet's amount is not a decimal string".to_string())?;
            Ok(Bet { kind, amount })
        })
        .collect()
}

/// A proven leaf and its height, or the answer a page gets when it is not proven.
type Proven = Result<(u64, Option<Vec<u8>>), Json>;

fn status(s: &str) -> (&'static str, Json) {
    ("status", Json::from(s))
}

impl Page {
    /// A signed casino book: `bets` is `[{"kind":…,"amount":"…"}]`, kinds from the game's
    /// catalogue. Signed by what signs play.
    pub fn house_bet(&mut self, game: u32, bets: &str, nonce: u64) -> Result<String, String> {
        let bets = bets_of(bets)?;
        Ok(signed(self.0.house_bet(GameId(game), bets, nonce)))
    }

    /// A signed claim of the MINE this account's EDGE has accrued.
    pub fn house_claim(&mut self, nonce: u64) -> String {
        signed(self.0.house_claim(nonce))
    }

    /// The key (hex) of a casino leaf: `bank` (the house), `edge` (an account's EDGE; `account`
    /// hex, or empty for this one), `close` and `pending` (by day), `queue` (by entry),
    /// `exposure` (by game), `totals` (an account's at a game), `recent` (an account's last
    /// rounds), `round` (an open round of the casino layer) or `book` (an open book's money).
    pub fn casino_key(&self, kind: &str, number: u64, account: &str) -> Result<String, String> {
        Ok(hex(&self.casino_key_of(kind, number, account)?))
    }

    fn casino_key_of(&self, kind: &str, number: u64, account: &str) -> Result<Vec<u8>, String> {
        let who = if account.is_empty() {
            AccountId(self.0.address())
        } else {
            AccountId(key(account)?)
        };
        Ok(match kind {
            "bank" => exec::house_bank_key(),
            "edge" => exec::edge_key(&who),
            "close" => exec::house_close_key(number),
            "pending" => exec::house_pending_key(number),
            "queue" => exec::house_queue_key(number),
            "exposure" => exec::house_exposure_key(GameId(number as u32)),
            "totals" => {
                exec::house_key(&mine_house::state::totals_key(&who, GameId(number as u32)))
            }
            "recent" => exec::house_key(&mine_house::state::recent_key(&who)),
            "round" => exec::house_key(&mine_house::state::round_key(number)),
            "book" => exec::house_round_key(number),
            _ => return Err(format!("no casino leaf {kind}")),
        })
    }

    /// A leaf of kind `kind` decoded as JSON, or `null` when there is none.
    fn decode(kind: &str, leaf: Option<&[u8]>) -> Result<Json, String> {
        let Some(bytes) = leaf else {
            return Ok(Json::Null);
        };
        let no = || format!("the leaf is not a casino {kind}");
        Ok(match kind {
            "bank" => view::bank(
                &kcodec::read_house_bank(bytes).ok_or_else(no)?,
                &HouseParams::settled(),
            ),
            // As stored: `edge_now` settles it to the last close.
            "edge" => view::edge(&kcodec::read_edge_account(bytes).ok_or_else(no)?),
            "close" | "pending" => {
                Json::from(kcodec::read_amount_leaf(bytes).ok_or_else(no)?.to_string())
            }
            "queue" => {
                let q = kcodec::read_house_queued(bytes).ok_or_else(no)?;
                Json::obj([
                    ("account", Json::from(hex(&q.account.0))),
                    ("owed", Json::from(q.owed.to_string())),
                    ("round", Json::from(q.round.to_string())),
                ])
            }
            "exposure" => {
                let x = kcodec::read_house_exposure(bytes).ok_or_else(no)?;
                Json::obj([
                    ("open", Json::from(x.open.to_string())),
                    ("hour", Json::from(x.hour.to_string())),
                    ("hourProfit", Json::from(x.hour_profit.to_string())),
                ])
            }
            "totals" => view::totals(&mine_house::state::decode_totals(bytes).ok_or_else(no)?),
            "recent" => Json::Arr(
                mine_house::state::decode_records(bytes)
                    .ok_or_else(no)?
                    .iter()
                    .map(view::record)
                    .collect(),
            ),
            "round" => view::round(&mine_house::state::decode_round(bytes).ok_or_else(no)?),
            "book" => {
                let b = kcodec::read_house_round(bytes).ok_or_else(no)?;
                Json::obj([
                    ("account", Json::from(hex(&b.account.0))),
                    ("game", Json::Int(i64::from(b.game.0))),
                    ("stake", Json::from(b.stake.to_string())),
                    ("maxProfit", Json::from(b.max_profit.to_string())),
                    ("cost", Json::from(b.cost.to_string())),
                    ("costFrac", Json::from(b.cost_frac.to_string())),
                ])
            }
            _ => return Err(format!("no casino leaf {kind}")),
        })
    }

    /// The proven leaf of a gateway's `read` reply for `key`, or why not.
    fn proven(&mut self, key: &[u8], reply: &str) -> Result<Proven, String> {
        let reply = Json::parse(reply).map_err(|_| "not JSON".to_string())?;
        let reply = mine_light::mining::Reply::parse(&reply, key)?;
        Ok(
            match self
                .0
                .read_mining(reply.height, key, reply.leaf.as_deref(), &reply.proof)
            {
                Read::Proven { leaf, height } => Ok((height, leaf)),
                Read::Later => Err(Json::obj([status("later")])),
                Read::Stale { height, top } => Err(Json::obj([
                    status("stale"),
                    ("height", Json::Int(height as i64)),
                    ("top", Json::Int(top as i64)),
                ])),
                Read::Bad(e) => Err(Json::obj([status("bad"), ("error", Json::from(e))])),
            },
        )
    }

    /// A gateway's answer to `read` of the casino leaf `kind` `number` (`account` as in
    /// [`Page::casino_key`]), held against a root this session verified.
    pub fn read_casino(&mut self, kind: &str, number: u64, account: &str, reply: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let key = self.casino_key_of(kind, number, account)?;
            Ok(match self.proven(&key, reply)? {
                Ok((height, leaf)) => Json::obj([
                    status("proven"),
                    ("height", Json::Int(height as i64)),
                    ("leaf", Self::decode(kind, leaf.as_deref())?),
                ]),
                Err(other) => other,
            })
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// The largest stake of each bet of a game now, from proven reads alone: the house's leaf
    /// and the game's exposure leaf (gateway `read` replies, proven present or proven absent) at
    /// one height, the time of the block this session verified at that height, and the genesis
    /// time and limits from the rules it checked (CASINO-GRILL findings 4 and 6). Nothing comes
    /// from a gateway's word or the device's clock; `{"status":"proven",…}` or why not.
    pub fn casino_limits(&mut self, game: u32, bank: &str, exposure: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let bank_key = self.casino_key_of("bank", 0, "")?;
            let exposure_key = self.casino_key_of("exposure", u64::from(game), "")?;
            let (h1, bank_leaf) = match self.proven(&bank_key, bank)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            let (h2, exposure_leaf) = match self.proven(&exposure_key, exposure)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            if h1 != h2 {
                return Err("the house and the exposure were proven at different heights".into());
            }
            let (genesis_ms, params) = self
                .0
                .casino_rules
                .ok_or("the chain's rules are not checked yet")?;
            let time_ms = self
                .0
                .light()
                .time_at(h1)
                .ok_or("no verified block at the proven height")?;
            let house = bank_leaf
                .as_deref()
                .and_then(kcodec::read_house_bank)
                .ok_or("no house leaf")?;
            let table = match exposure_leaf.as_deref() {
                None => Default::default(),
                Some(b) => kcodec::read_house_exposure(b).ok_or("not an exposure leaf")?,
            };
            let mut j = limits_of(GameId(game), &params, &house, table, genesis_ms, time_ms);
            if let Json::Obj(ref mut m) = j {
                m.insert("status".into(), Json::from("proven"));
                m.insert("height".into(), Json::Int(h1 as i64));
                m.insert("timeMs".into(), Json::from(time_ms.to_string()));
            }
            Ok(j)
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// The days whose closes (`close` leaves) an EDGE leaf (hex, as `read_casino` of `edge`
    /// carried it) needs to be settled: each pending day and the day after.
    pub fn edge_close_days(edge_leaf: &str) -> Result<String, String> {
        let a = parse_hex(edge_leaf)
            .as_deref()
            .and_then(kcodec::read_edge_account)
            .ok_or_else(|| "not an EDGE leaf".to_string())?;
        let mut days: Vec<u64> = a.pending.iter().flat_map(|(d, _)| [*d, d + 1]).collect();
        days.sort_unstable();
        days.dedup();
        Ok(Json::Arr(days.into_iter().map(|d| Json::Int(d as i64)).collect()).canonical())
    }

    /// An account's EDGE as it stands, settled by the chain's own rule from proven leaves: the
    /// house's (for the index), the account's EDGE leaf, and the closes of the days
    /// [`Page::edge_close_days`] names (`closes` is a JSON list of `{"day":…,"reply":…}`). Every
    /// reply must be proven at the same height. `{"status":"proven","edge":…}` or why not.
    pub fn edge_now(&mut self, account: &str, bank: &str, edge: &str, closes: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let bank_key = self.casino_key_of("bank", 0, "")?;
            let edge_key = self.casino_key_of("edge", 0, account)?;
            let (h1, bank_leaf) = match self.proven(&bank_key, bank)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            let (h2, edge_leaf) = match self.proven(&edge_key, edge)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            if h1 != h2 {
                return Err("the house and the EDGE were proven at different heights".into());
            }
            let house = bank_leaf
                .as_deref()
                .and_then(kcodec::read_house_bank)
                .ok_or_else(|| "no house leaf".to_string())?;
            let Some(stored) = edge_leaf.as_deref().map(kcodec::read_edge_account) else {
                return Ok(Json::obj([
                    status("proven"),
                    ("height", Json::Int(h1 as i64)),
                    ("edge", view::edge(&Default::default())),
                ]));
            };
            let stored = stored.ok_or_else(|| "not an EDGE leaf".to_string())?;
            let list = Json::parse(closes).map_err(|_| "the closes are not JSON".to_string())?;
            // The days the stored leaf needs, derived here and never taken from the gateway:
            // each must come back once, proven present or proven absent, and no other.
            let mut needed: std::collections::BTreeSet<u64> = stored
                .pending
                .iter()
                .flat_map(|(d, _)| [*d, d + 1])
                .collect();
            let mut map = mine_kernel::store::Map::new();
            for c in list.as_arr().ok_or("the closes are not a list")? {
                let day = c
                    .get("day")
                    .and_then(Json::as_int)
                    .and_then(|d| u64::try_from(d).ok())
                    .ok_or("a close has no day")?;
                if !needed.remove(&day) {
                    return Err(format!("close {day} was not asked for, or came twice"));
                }
                let reply = c
                    .get("reply")
                    .map(Json::canonical)
                    .ok_or("a close has no reply")?;
                let key = self.casino_key_of("close", day, "")?;
                match self.proven(&key, &reply)? {
                    Ok((h, leaf)) if h == h1 => {
                        if let Some(bytes) = leaf.as_deref() {
                            let v = kcodec::read_amount_leaf(bytes)
                                .ok_or_else(|| format!("close {day} is not a close leaf"))?;
                            map.insert(day, v);
                        }
                    }
                    Ok(_) => return Err("a close was proven at another height".into()),
                    Err(other) => return Ok(other),
                }
            }
            if let Some(day) = needed.first() {
                return Err(format!("close {day} is needed and was not sent"));
            }
            let now = mine_kernel::house::settled(&stored, house.index, &map);
            Ok(Json::obj([
                status("proven"),
                ("height", Json::Int(h1 as i64)),
                ("edge", view::edge(&now)),
            ]))
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// A casino game's catalogue: its bets, what each pays and its exact C per unit.
    pub fn casino_catalogue(game: u32) -> String {
        view::catalogue(GameId(game)).canonical()
    }

    /// The casino's games, each with its catalogue.
    pub fn casino_games() -> String {
        Json::Arr(
            mine_house::GAMES
                .iter()
                .map(|g| view::catalogue(*g))
                .collect(),
        )
        .canonical()
    }

    /// A book's quote as the chain would freeze it: stake, maximum profit and C (the EDGE it
    /// earns, whole units and the remainder in 10^-18), or `{"error":…}`.
    pub fn casino_quote(game: u32, bets: &str) -> String {
        match bets_of(bets) {
            Ok(list) => view::quote(GameId(game), &list),
            Err(e) => Json::obj([("error", Json::from(e))]),
        }
        .canonical()
    }

    /// What a book returns on a drawn outcome (hex, as a settled round's record carries it):
    /// each bet's gross, the stake included, by the engine's rule; or `{"error":…}`.
    pub fn casino_settle(game: u32, bets: &str, outcome: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let list = bets_of(bets)?;
            let o = parse_hex(outcome).ok_or("the outcome is not hex")?;
            // The rules take the outcome as their input: any game's, by its own module.
            let s = mine_house::round::settle(GameId(game), &list, &o)
                .ok_or("not a valid book, or not an outcome of this game")?;
            Ok(Json::obj([
                (
                    "returns",
                    Json::Arr(
                        s.returns
                            .iter()
                            .map(|v| Json::from(v.to_string()))
                            .collect(),
                    ),
                ),
                ("returned", Json::from(s.returned().to_string())),
            ]))
        })();
        out.unwrap_or_else(|e| Json::obj([("error", Json::from(e))]))
            .canonical()
    }
}

/// The largest stake of each bet of a game, by the kernel's rule, from the house's leaf and the
/// game's exposure at block time `time_ms` of a chain whose genesis is `genesis_ms`.
fn limits_of(
    game: GameId,
    params: &HouseParams,
    house: &mine_kernel::HouseBank,
    table: mine_kernel::Exposure,
    genesis_ms: u64,
    time_ms: u64,
) -> Json {
    let on = mine_kernel::house::game_bit(game).is_some_and(|b| house.games & b != 0);
    let room = |long: bool| {
        if on {
            mine_kernel::house::headroom_of(
                params,
                house,
                table,
                mine_kernel::house::hour_at(genesis_ms, time_ms),
                long,
            )
        } else {
            0
        }
    };
    // A bet above 100 times is held to A1 at 0.5%.
    let largest: BTreeMap<u64, u128> = mine_house::games::catalogue(game)
        .iter()
        .map(|e| {
            let long = e.pays + 1 > mine_kernel::house::LONG_RETURN;
            let most = (room(long) / e.pays.max(1)).min(mine_house::games::MOST_STAKE);
            (e.kind, most - most % mine_house::games::QUANTUM)
        })
        .collect();
    Json::obj([
        ("on", Json::Bool(on)),
        ("headroom", Json::from(room(false).to_string())),
        (
            "largest",
            Json::Arr(
                largest
                    .values()
                    .map(|v| Json::from(v.to_string()))
                    .collect(),
            ),
        ),
    ])
}
