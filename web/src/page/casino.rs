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

/// A round's strike as the page passes it (a record's or an open round's `strike`): a JSON list of
/// whole multiples, one for each of the game's tables, or empty.
fn strikes_of(text: &str) -> Result<Vec<u32>, String> {
    match Json::parse(text).map_err(|_| "not JSON".to_string())? {
        Json::Arr(a) => a
            .iter()
            .map(|m| m.as_int().and_then(|i| u32::try_from(i).ok()))
            .collect::<Option<_>>()
            .ok_or_else(|| "a strike is a list of whole multiples".to_string()),
        _ => Err("a strike is a list of whole multiples".into()),
    }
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

    /// A signed book that joins this account's open hand (Ridge: bets placed between rolls of a
    /// hand in progress; no bonus bet, and a Pass Line or Don't Pass only on a come-out).
    pub fn house_join(
        &mut self,
        game: u32,
        hand: u64,
        bets: &str,
        nonce: u64,
    ) -> Result<String, String> {
        let bets = bets_of(bets)?;
        Ok(signed(self.0.house_join(GameId(game), hand, bets, nonce)))
    }

    /// A signed choice in an open round: `houseAct` (Ridge's roll, take-down or odds).
    pub fn house_act(&mut self, round: u64, step: u32, action: u8) -> String {
        signed(self.0.house_act(round, step, action))
    }

    /// A signed claim of the MINE this account's EDGE has accrued.
    pub fn house_claim(&mut self, nonce: u64) -> String {
        signed(self.0.house_claim(nonce))
    }

    /// A signed gift of `amount` (a decimal string) to the Hearth.
    pub fn hearth_give(&mut self, amount: &str, nonce: u64) -> Result<String, String> {
        let amount: u128 = amount
            .parse()
            .map_err(|_| "the amount is not a decimal string".to_string())?;
        Ok(signed(self.0.hearth_give(amount, nonce)))
    }

    /// A signed take from the Hearth.
    pub fn hearth_take(&mut self, nonce: u64) -> String {
        signed(self.0.hearth_take(nonce))
    }

    /// A signed gift of `amount` (a decimal string) of light left for the day's close.
    pub fn hearth_leave(&mut self, amount: &str, nonce: u64) -> Result<String, String> {
        let amount: u128 = amount
            .parse()
            .map_err(|_| "the amount is not a decimal string".to_string())?;
        Ok(signed(self.0.hearth_leave(amount, nonce)))
    }

    /// A signed gift of glow to `to` (hex) at casino game `game`.
    pub fn house_glow(&mut self, to: &str, game: u32, seq: u64) -> Result<String, String> {
        Ok(signed(self.0.house_glow(key(to)?, GameId(game), seq)))
    }

    /// A signed tip of `amount` (a decimal string) to `to` (hex) at casino game `game`.
    pub fn house_tip(
        &mut self,
        to: &str,
        game: u32,
        amount: &str,
        nonce: u64,
    ) -> Result<String, String> {
        let amount: u128 = amount
            .parse()
            .map_err(|_| "the amount is not a decimal string".to_string())?;
        Ok(signed(self.0.house_tip(
            key(to)?,
            GameId(game),
            amount,
            nonce,
        )))
    }

    /// The key (hex) of a casino leaf: `bank` (the house), `edge` (an account's EDGE; `account`
    /// hex, or empty for this one), `close` and `pending` (by day), `queue` (by entry),
    /// `exposure` (by game), `totals` (an account's at a game), `recent` (an account's last
    /// rounds), `round` (an open round of the casino layer), `shared` (an open shared round or
    /// ladder, by its number), `cycle` (a shared ladder's current window or climb, by game),
    /// `book` (an open book's money),
    /// `pool` (a game's jackpot pool), `day` (an account's casino day), `hearth`, `presence` (an
    /// account's), `glow` (an account's inbox of glow), `gifts` (`account` is the giver's hex
    /// then the receiver's), or the house's ledger for its owners: `ledger` (a game's, by game),
    /// `today`, `closes` and `edgeDays` (an account's EDGE by day).
    pub fn casino_key(&self, kind: &str, number: u64, account: &str) -> Result<String, String> {
        Ok(hex(&self.casino_key_of(kind, number, account)?))
    }

    fn casino_key_of(&self, kind: &str, number: u64, account: &str) -> Result<Vec<u8>, String> {
        if kind == "gifts" {
            // The giver's hex then the receiver's, each with or without its 0x.
            let both = account.replace("0x", "");
            if both.len() != 128 {
                return Err(
                    "gifts names the giver's and the receiver's hex, one after the other".into(),
                );
            }
            let (from, to) = both.split_at(64);
            return Ok(exec::house_key(&mine_house::state::gifts_key(
                &AccountId(key(&format!("0x{from}"))?),
                &AccountId(key(&format!("0x{to}"))?),
            )));
        }
        let who = if account.is_empty() {
            AccountId(self.0.address())
        } else {
            AccountId(key(account)?)
        };
        Ok(match kind {
            "bank" => exec::house_bank_key(),
            "globals" => exec::globals_key(),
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
            "shared" => exec::house_key(&mine_house::state::shared_key(number)),
            "cycle" => exec::house_key(&mine_house::state::cycle_key(GameId(number as u32))),
            "hand" => exec::house_key(&mine_house::state::hand_key(number)),
            "lastHand" => exec::house_key(&mine_house::state::last_hand_key(&who)),
            "book" => exec::house_round_key(number),
            "pool" => exec::jackpot_key(GameId(number as u32)),
            "day" => exec::day_key(&who),
            "hearth" => exec::hearth_key(),
            "presence" => exec::house_key(&mine_house::state::presence_key(&who)),
            "glow" => exec::house_key(&mine_house::state::inbox_key(&who)),
            "ledger" => exec::house_key(&mine_house::ledger::game_key(GameId(number as u32))),
            "today" => exec::house_key(mine_house::ledger::TODAY_KEY),
            "closes" => exec::house_key(mine_house::ledger::CLOSES_KEY),
            "edgeDays" => exec::house_key(&mine_house::ledger::edge_key(&who)),
            _ => return Err(format!("no casino leaf {kind}")),
        })
    }

    /// A leaf of kind `kind` decoded as JSON, or `null` when there is none.
    fn decode(
        &mut self,
        kind: &str,
        number: u64,
        height: u64,
        leaf: Option<&[u8]>,
    ) -> Result<Json, String> {
        let Some(bytes) = leaf else {
            return Ok(Json::Null);
        };
        let no = || format!("the leaf is not a casino {kind}");
        Ok(match kind {
            "bank" => {
                let params = self
                    .0
                    .casino_rules
                    .map(|(_, p, _, _)| p)
                    .unwrap_or_else(HouseParams::settled);
                view::bank_at_version(
                    &kcodec::read_house_bank(bytes).ok_or_else(no)?,
                    &params,
                    self.0.rules_version,
                )
            }
            "globals" => {
                let rv = kcodec::read_rules_version(bytes).ok_or_else(no)?;
                self.0.note_rules_version(height, rv);
                Json::obj([("rulesVersion", Json::Int(i64::from(rv)))])
            }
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
            "shared" => view::shared(&mine_house::state::decode_shared(bytes).ok_or_else(no)?),
            "cycle" => view::ladder_cycle(&mine_house::state::decode_cycle(bytes).ok_or_else(no)?),
            "hand" | "lastHand" => {
                view::hand(&mine_house::state::decode_hand(bytes).ok_or_else(no)?)
            }
            "book" => {
                let b = kcodec::read_house_round(bytes).ok_or_else(no)?;
                Json::obj([
                    ("account", Json::from(hex(&b.account.0))),
                    ("game", Json::Int(i64::from(b.game.0))),
                    ("stake", Json::from(b.stake.to_string())),
                    ("maxProfit", Json::from(b.max_profit.to_string())),
                    ("cost", Json::from(b.cost.to_string())),
                    ("costFrac", Json::from(b.cost_frac.to_string())),
                    ("feed", Json::from(b.feed.to_string())),
                    (
                        "hand",
                        b.hand.map_or(Json::Null, |h| Json::from(h.to_string())),
                    ),
                ])
            }
            "pool" => {
                let p = kcodec::read_jackpot_pool(bytes).ok_or_else(no)?;
                view::pool(GameId(number as u32), &p, None)
            }
            // As stored: `casino_day` counts it as zero on another day than the house's.
            "day" => view::day(&kcodec::read_day_tally(bytes).ok_or_else(no)?),
            "hearth" => view::hearth(&kcodec::read_hearth(bytes).ok_or_else(no)?),
            "presence" => {
                view::presence(&mine_house::state::decode_presence(bytes).ok_or_else(no)?)
            }
            "glow" => view::inbox(&mine_house::state::decode_inbox(bytes).ok_or_else(no)?),
            "gifts" => view::gifts(&mine_house::state::decode_gifts(bytes).ok_or_else(no)?),
            "ledger" => view::game_ledger(&mine_house::ledger::decode_game(bytes).ok_or_else(no)?),
            "today" => view::ledger_today(&mine_house::ledger::decode_today(bytes).ok_or_else(no)?),
            "closes" => {
                view::ledger_closes(&mine_house::ledger::decode_closes(bytes).ok_or_else(no)?)
            }
            "edgeDays" => {
                view::edge_days(&mine_house::ledger::decode_edge_days(bytes).ok_or_else(no)?)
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
    /// [`Page::casino_key`]), held against a root this session verified. A cycle read includes
    /// the verified block time at that root's height.
    pub fn read_casino(&mut self, kind: &str, number: u64, account: &str, reply: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let key = self.casino_key_of(kind, number, account)?;
            Ok(match self.proven(&key, reply)? {
                Ok((height, leaf)) => {
                    let decoded = self.decode(kind, number, height, leaf.as_deref())?;
                    let mut result = Json::obj([
                        status("proven"),
                        ("height", Json::Int(height as i64)),
                        ("leaf", decoded),
                    ]);
                    if kind == "cycle" {
                        let time = self
                            .0
                            .light()
                            .time_at(height)
                            .ok_or("no verified block at the proven height")?;
                        if let Json::Obj(ref mut fields) = result {
                            fields.insert("timeMs".into(), Json::from(time.to_string()));
                        }
                    }
                    result
                }
                Err(other) => other,
            })
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// The most one tap of a passkey may grant a session key now, from proven reads alone: the
    /// kernel's globals leaf (a gateway's `read` reply for the key `kg`), whose ladder says what
    /// the lowest buy-in stands at, and the rules this session checked, which say how many lowest
    /// buy-ins a prompt may grant (`State::prompt_ceilings`). The page asks for no more than
    /// `limit` a day and `tips` of tips: a grant above them is refused `OverCeiling`, and the
    /// ceiling falls tenfold each time the ladder moves (the proofs and keys review, 2026-11-15).
    /// `{"status":"proven","height":…,"limit":"…","tips":"…","lowestBuyIn":"…","moves":…}` or why
    /// not.
    pub fn prompt_ceilings(&mut self, globals: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let key = mine_node::exec::globals_key();
            let (height, leaf) = match self.proven(&key, globals)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            let leaf = leaf.ok_or("the kernel's globals leaf is absent")?;
            let ladder = mine_node::kcodec::read_ladder(&leaf).ok_or("the ladder does not read")?;
            if let Some(rv) = mine_node::kcodec::read_rules_version(&leaf) {
                self.0.note_rules_version(height, rv);
            }
            let (limit, tips) = self
                .0
                .prompt_buy_ins
                .ok_or("the chain's rules are not checked yet")?;
            let opening = self
                .0
                .buy_in(0)
                .ok_or("the chain's rules are not checked yet")?;
            let lowest = opening / mine_kernel::state::ladder_divisor(ladder.moves);
            Ok(Json::obj([
                status("proven"),
                ("height", Json::Int(height as i64)),
                ("limit", Json::Str(lowest.saturating_mul(limit).to_string())),
                ("tips", Json::Str(lowest.saturating_mul(tips).to_string())),
                ("lowestBuyIn", Json::Str(lowest.to_string())),
                ("moves", Json::Int(i64::from(ladder.moves))),
                ("rulesVersion", Json::Int(i64::from(self.0.rules_version))),
            ]))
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
        self.casino_limits_with_globals(game, bank, exposure, None)
    }

    /// Same as [`Page::casino_limits`], additionally accepting an optional gateway `read` reply for
    /// the kernel's globals leaf (`kg`) so `rules_version` updates cryptographically with zero
    /// manual reload on the exact block an upgrade activates (PRRP-151).
    pub fn casino_limits_with_globals(
        &mut self,
        game: u32,
        bank: &str,
        exposure: &str,
        globals: Option<&str>,
    ) -> String {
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
            let mut rules_version = self.0.rules_version;
            if let Some(g) = globals.filter(|s| !s.is_empty()) {
                let globals_key = exec::globals_key();
                if let Ok(Ok((hg, Some(leaf)))) = self.proven(&globals_key, g) {
                    if let Some(rv) = kcodec::read_rules_version(&leaf) {
                        self.0.note_rules_version(hg, rv);
                        rules_version = if hg == h1 { rv } else { self.0.rules_version };
                    }
                }
            }
            let (genesis_ms, params, hour_ms, day_ms) = self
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
            let mut j = limits_of(
                GameId(game),
                &params,
                &house,
                table,
                genesis_ms,
                hour_ms,
                time_ms,
                rules_version,
            );
            if let Json::Obj(ref mut m) = j {
                m.insert("status".into(), Json::from("proven"));
                m.insert("height".into(), Json::Int(h1 as i64));
                m.insert("timeMs".into(), Json::from(time_ms.to_string()));
                m.insert("rulesVersion".into(), Json::Int(i64::from(rules_version)));
                // The next daily close, from the proven house leaf's last closed day and the
                // checked rules' genesis and day: the first block at or after it closes the day.
                let next = (house.closed + 1)
                    .checked_mul(day_ms)
                    .and_then(|t| t.checked_add(genesis_ms))
                    .ok_or("the next close is past the clock")?;
                m.insert("dayMs".into(), Json::from(day_ms.to_string()));
                m.insert("nextCloseMs".into(), Json::from(next.to_string()));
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

    /// A game's jackpot pool from a proven read of its leaf, with the exact chance a book of
    /// `stake` (a decimal string) would win it now: `{"status":"proven","pool":…}` (`pool` null
    /// for a game with none) or why not.
    pub fn casino_jackpot(&mut self, game: u32, stake: &str, reply: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let stake: u128 = stake
                .parse()
                .map_err(|_| "the stake is not a decimal string".to_string())?;
            let key = self.casino_key_of("pool", u64::from(game), "")?;
            let (height, leaf) = match self.proven(&key, reply)? {
                Ok(x) => x,
                Err(other) => return Ok(other),
            };
            let pool = match leaf.as_deref() {
                None => Json::Null,
                Some(b) => {
                    let p = kcodec::read_jackpot_pool(b).ok_or("not a pool leaf")?;
                    view::pool(GameId(game), &p, Some(stake))
                }
            };
            Ok(Json::obj([
                status("proven"),
                ("height", Json::Int(height as i64)),
                ("pool", pool),
            ]))
        })();
        out.unwrap_or_else(|e| Json::obj([status("bad"), ("error", Json::from(e))]))
            .canonical()
    }

    /// An account's casino day as it stands, from proven reads at one height of the house (its
    /// `closed` day is the chain's day), the account's day leaf (proven present or absent) and
    /// the Hearth: its net against the house and the C it paid since the last close, counted as
    /// zero if the leaf is of an earlier day, and what it may take from the Hearth now (`due`,
    /// then `mayTake` at most the Hearth's balance). `{"status":"proven",…}` or why not.
    pub fn casino_day(&mut self, account: &str, bank: &str, day: &str, hearth: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let bank_key = self.casino_key_of("bank", 0, "")?;
            let day_key = self.casino_key_of("day", 0, account)?;
            let hearth_key = self.casino_key_of("hearth", 0, "")?;
            let mut proven = Vec::new();
            for (key, reply) in [(&bank_key, bank), (&day_key, day), (&hearth_key, hearth)] {
                match self.proven(key, reply)? {
                    Ok(x) => proven.push(x),
                    Err(other) => return Ok(other),
                }
            }
            if proven.iter().any(|(h, _)| *h != proven[0].0) {
                return Err(
                    "the house, the day and the Hearth were proven at different heights".into(),
                );
            }
            let house = proven[0]
                .1
                .as_deref()
                .and_then(kcodec::read_house_bank)
                .ok_or("no house leaf")?;
            let stored = match proven[1].1.as_deref() {
                None => None,
                Some(b) => Some(kcodec::read_day_tally(b).ok_or("not a day leaf")?),
            };
            let h = proven[2]
                .1
                .as_deref()
                .and_then(kcodec::read_hearth)
                .ok_or("no Hearth leaf")?;
            let t = mine_kernel::hearth::tally_on(stored.as_ref(), house.closed);
            let due = mine_kernel::hearth::due(&t);
            Ok(Json::obj([
                status("proven"),
                ("height", Json::Int(proven[0].0 as i64)),
                ("day", view::day(&t)),
                ("hearth", view::hearth(&h)),
                ("mayTake", Json::from(due.min(h.balance).to_string())),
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

    /// A Ridge (Craps) round replayed by the rules from its book and what it has shown (hex: an
    /// open round's `shown`, or a settled record's outcome): `mine_house::view::craps`, or
    /// `{"error":…}`.
    pub fn casino_craps(bets: &str, shown: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let list = bets_of(bets)?;
            let e = parse_hex(shown).ok_or("the events are not hex")?;
            view::craps(&list, &e).ok_or_else(|| "not a round Ridge could have played".to_string())
        })();
        out.unwrap_or_else(|e| Json::obj([("error", Json::from(e))]))
            .canonical()
    }

    /// A Span (Blackjack) round replayed by the rules from its book and what it has shown (hex),
    /// with the true odds at a choice: `mine_house::view::span`, or `{"error":…}`.
    pub fn casino_span(bets: &str, shown: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let list = bets_of(bets)?;
            let e = parse_hex(shown).ok_or("the events are not hex")?;
            view::span(&list, &e).ok_or_else(|| "not a round Span could have played".to_string())
        })();
        out.unwrap_or_else(|e| Json::obj([("error", Json::from(e))]))
            .canonical()
    }

    /// An Equinox (coin flip) round replayed by the rules from its book and what it has shown
    /// (hex), with no strike: [`Page::casino_equinox_struck`] with `[]`.
    pub fn casino_equinox(bets: &str, shown: &str) -> String {
        Self::casino_equinox_struck(bets, shown, "[]")
    }

    /// An Equinox round replayed by the rules from its book, what it has shown (hex) and its
    /// strike (JSON, the open round's or the record's `strike`: `[]` for none, else one multiple,
    /// 1 when not struck): `mine_house::view::equinox_struck`, or `{"error":…}`. A struck flip's
    /// worth, next, back and ride cost, and the round's C, are at the strike's multiple, as the
    /// chain pays them (the chain digest's finding 4).
    pub fn casino_equinox_struck(bets: &str, shown: &str, strike: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let list = bets_of(bets)?;
            let e = parse_hex(shown).ok_or("the events are not hex")?;
            let strikes = strikes_of(strike)?;
            let tables = mine_house::games::game(mine_house::games::EQUINOX)
                .map_or(0, |g| g.tempers().len());
            if strikes.len() > tables {
                return Err("one multiple for each of the game's tables".into());
            }
            view::equinox_struck(&list, &e, &strikes)
                .ok_or_else(|| "not a round Equinox could have played".to_string())
        })();
        out.unwrap_or_else(|e| Json::obj([("error", Json::from(e))]))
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

    /// Each bet's gross on a drawn outcome with its round's strikes (`docs/design/LIGHTNING.md`):
    /// `strike` is the record's list, one multiple per table of the game's tempers, as a JSON
    /// array (`[1, 4]`); an empty list is a round with no lightning, the same as `casinoSettle`.
    /// What the chain paid, worked out again from the rules for the page to stage.
    pub fn casino_settle_struck(game: u32, bets: &str, outcome: &str, strike: &str) -> String {
        let out = (|| -> Result<Json, String> {
            let list = bets_of(bets)?;
            let o = parse_hex(outcome).ok_or("the outcome is not hex")?;
            let strikes = strikes_of(strike)?;
            let g = mine_house::games::game(GameId(game)).ok_or("no such game")?;
            if !strikes.is_empty() && strikes.len() != g.tempers().len() {
                return Err("one multiple for each of the game's tables".into());
            }
            let s = mine_house::round::settle_struck(g, &list, &o, &strikes)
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
/// game's exposure at block time `time_ms` of a chain whose genesis is `genesis_ms` under
/// `rules_version`.
#[expect(
    clippy::too_many_arguments,
    reason = "pure limits helper keeps proven leaf fields flat without extra wrapper types"
)]
fn limits_of(
    game: GameId,
    params: &HouseParams,
    house: &mine_kernel::HouseBank,
    table: mine_kernel::Exposure,
    genesis_ms: u64,
    hour_ms: u64,
    time_ms: u64,
    rules_version: u32,
) -> Json {
    let on = mine_kernel::house::game_bit(game).is_some_and(|b| house.games & b != 0);
    let hour = mine_kernel::house::hour_at(genesis_ms, hour_ms, time_ms);
    let room = |long: bool| {
        if on {
            mine_kernel::house::headroom_of_version(
                params,
                house,
                table,
                hour,
                long,
                rules_version,
            )
        } else {
            0
        }
    };
    // A bet above 100 times is held to A1 at long_book_bps.
    let largest: BTreeMap<u64, u128> = mine_house::games::catalogue(game)
        .iter()
        .map(|e| {
            let (profit, long) = mine_house::view::profit_per_unit(game, e);
            let most = (room(long) / profit.max(1)).min(mine_house::games::MOST_STAKE);
            (e.kind, most - most % mine_house::games::QUANTUM)
        })
        .collect();
    // How full each of A1 to A4 is now, as the kernel counts it under `rules_version`.
    let k = mine_kernel::house::capacity_of_version(params, house, 0, rules_version);
    let (book_bps, long_book_bps, table_hour_bps, casino_hour_bps, table_open_bps, open_bps) =
        mine_kernel::house::effective_admission_bps(params, rules_version);
    let in_hour = |h: u64, profit: u128| if h == hour { profit } else { 0 };
    let part = mine_kernel::num::part;
    let gauge = |used: u128, cap: u128| {
        Json::obj([
            ("used", Json::from(used.to_string())),
            ("cap", Json::from(cap.to_string())),
        ])
    };
    let load = Json::obj([
        ("capacity", Json::from(k.to_string())),
        ("book", Json::from(part(k, book_bps).to_string())),
        ("longBook", Json::from(part(k, long_book_bps).to_string())),
        (
            "tableHour",
            gauge(
                in_hour(table.hour, table.hour_profit),
                part(k, table_hour_bps),
            ),
        ),
        (
            "casinoHour",
            gauge(
                in_hour(house.hour, house.hour_profit),
                part(k, casino_hour_bps),
            ),
        ),
        ("tableOpen", gauge(table.open, part(k, table_open_bps))),
        ("open", gauge(house.open_profit, part(k, open_bps))),
    ]);
    Json::obj([
        ("on", Json::Bool(on)),
        ("load", load),
        // A1 at 2% for a book with no bet above 100 times, and at 0.5% for one with any: the page
        // checks a book against the one its quote's `long` names, as the kernel does.
        ("headroom", Json::from(room(false).to_string())),
        ("longHeadroom", Json::from(room(true).to_string())),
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
