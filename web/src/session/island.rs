//! The island's market and the account's stake, for a session: what the page needs to trade
//! and to stake, held to the same rule as a table. The market is the forward on MINE's launch
//! price (GDD 9.5). A trade, a close, a claim, a stake and a notice to unstake are signed here;
//! the contract, its pool, its daily prices, the bank, the account's position, the supply and
//! the stake are read from leaves proven under a certified root; and whether the chain carried
//! a trade or a stake out is decided from what those leaves show moved, not from a gateway's
//! receipt. A quote is the kernel's own arithmetic on the pool as last proven.
//!
//! The market's leaves are watched only while the page asks for them ([`Session::market`]).
//! A buy-in waiting for a seat does not blind them: the market is proven at every block either
//! way, and the gateway's cap on watched leaves leaves room for both.
use super::{AccountHead, Checked, Session, Signed};
use mine_core::Json;
use mine_kernel::{
    forward, perp::PerpUserCall, underlier::FillSide, Asset, Forward, Position, ProductId, Side,
    Stake, TxBody,
};
use mine_node::{
    exec::{forward_key, globals_key, position_key, stake_key},
    kcodec::{self, Market},
    types::Call,
};

/// What the session keeps of the island between blocks.
#[derive(Clone, Debug, Default)]
pub struct Island {
    /// Whether the page asked for the market's leaves.
    on: bool,
    /// The swap fee, from the rules the anchor names.
    pub(super) fee_bps: Option<u32>,
    /// The market as last proven.
    market: Option<Market>,
    /// The account's stake as last proven, with the height. No leaf is a stake of nothing.
    stake: Option<(u64, Stake)>,
    /// The forward as last proven, with the height and the rewards not yet paid.
    forward: Option<(u64, Forward, u128)>,
    /// The account's shares of the forward as last proven, with the height. No leaf is none.
    position: Option<(u64, Option<Position>)>,
    /// The same as the block before that proved it, for the verdicts.
    position_before: Option<(u64, Option<Position>)>,
}

fn dec(v: u128) -> Json {
    Json::from(v.to_string())
}

fn market_json(m: &Market) -> Json {
    Json::obj([
        ("height", Json::Int(m.height as i64)),
        ("timeMs", Json::Int(m.time_ms as i64)),
        ("epoch", Json::Int(m.epoch as i64)),
        ("day", Json::Int(m.day as i64)),
        ("genesis", dec(m.genesis)),
        ("mined", dec(m.mined)),
        ("treasuryCredit", dec(m.treasury_credit)),
        ("burned", dec(m.burned)),
        ("unchecked", dec(m.unchecked)),
        ("owed", dec(m.owed)),
        ("embers", dec(m.embers)),
        ("embersDestroyed", dec(m.embers_destroyed)),
        ("stakingOpen", Json::Bool(m.staking_open)),
        ("poolEmbers", dec(m.pool_embers)),
        ("poolMine", dec(m.pool_mine)),
        ("bankEmbers", dec(m.bank_embers)),
        ("bankMine", dec(m.bank_mine)),
        ("bankBusy", Json::Bool(m.bank_busy)),
        ("bankTradedEpoch", Json::Int(m.bank_traded_epoch as i64)),
        ("incentives", dec(m.incentives)),
    ])
}

/// The forward as the page reads it. Amounts are decimals in the smallest unit; a price is in
/// 10^-12 USDC for one MINE; shares are units of notional, 10^-9 USDC each.
fn forward_json(height: u64, f: &Forward, rewards: u128) -> Json {
    Json::obj([
        ("height", Json::Int(height as i64)),
        ("contract", Json::Int(i64::from(f.contract))),
        ("open", Json::Bool(f.open)),
        ("openedDay", Json::Int(f.opened_day as i64)),
        ("day", Json::Int(f.day as i64)),
        ("floor", dec(f.floor)),
        ("set", dec(f.set)),
        (
            "price",
            dec(forward::price_of(f.floor, f.pool_buy, f.pool_sell)),
        ),
        ("poolBuy", dec(f.pool_buy)),
        ("poolSell", dec(f.pool_sell)),
        ("poolIn", dec(f.pool_in)),
        ("sets", dec(f.sets)),
        ("pot", dec(f.pot)),
        ("heldBuy", dec(f.held_buy)),
        ("heldSell", dec(f.held_sell)),
        ("steps", Json::Int(i64::from(f.steps))),
        ("maker", dec(f.maker)),
        ("bankMine", dec(f.bank.mine)),
        ("bankBuy", dec(f.bank.buy)),
        ("bankSell", dec(f.bank.sell)),
        ("bankBusy", Json::Bool(f.bank.busy)),
        ("bankTraded", Json::Int(f.bank.traded as i64)),
        ("dayUnits", dec(f.day_units)),
        ("dayMine", dec(f.day_mine)),
        (
            "prices",
            Json::Arr(f.prices.iter().map(|p| dec(*p)).collect()),
        ),
        ("lastPrice", dec(f.last_price)),
        ("lastFloor", dec(f.last_floor)),
        ("lastSet", dec(f.last_set)),
        ("listed", dec(f.listed)),
        ("depthDue", dec(f.depth_due)),
        ("stepDays", Json::Int(i64::from(f.step_days))),
        ("stepDue", Json::Bool(f.step_due)),
        ("rewards", dec(rewards)),
        ("vaultStatus", Json::from(f.vault_status.as_str())),
        ("vaultAllocation", dec(f.vault_allocation)),
        ("vaultIncome", dec(f.vault_income)),
        ("vaultPaid", dec(f.vault_paid)),
        ("vaultDistributed", dec(f.vault_distributed)),
        ("queueDebt", dec(f.queue_debt)),
        ("queueHead", Json::Int(f.queue_head as i64)),
        ("queueTail", Json::Int(f.queue_tail as i64)),
        (
            "queueLength",
            Json::Int(f.queue_tail.saturating_sub(f.queue_head) as i64),
        ),
        ("openProfit", dec(f.open_profit)),
        (
            "reservedExposure",
            dec(f.open_profit.saturating_add(f.pool_in)),
        ),
        ("totalBacking", dec(forward::total_backing(f))),
    ])
}

/// The account's shares as the page reads them, with what the forward owes it now where the
/// proven leaves say: for the open contract, the MINE between the floors for a step it held
/// through (`owed`); for the contract that settled last, its whole payout by the kernel's rule
/// (`due`, with `settled` true).
fn position_json(p: &Position, f: Option<&Forward>) -> Json {
    let live = f.is_some_and(|f| f.open && f.contract == p.contract);
    // The contract that settled last: the one before the open one, or the last listed.
    let last = f.is_some_and(|f| f.last_price > 0 && p.contract + u32::from(f.open) == f.contract);
    let mut owed = 0u128;
    let mut due = None;
    if let Some(f) = f {
        if live {
            owed = p.buy.saturating_mul(p.set.saturating_sub(f.set));
        } else if last && p.set >= f.last_set {
            let stepped = p.buy.saturating_mul(p.set - f.last_set);
            let sum = stepped
                .checked_add(forward::buy_pay(
                    p.buy,
                    f.last_set,
                    f.last_floor,
                    f.last_price,
                ))
                .and_then(|v| {
                    v.checked_add(forward::sell_pay(
                        p.sell,
                        f.last_set,
                        f.last_floor,
                        f.last_price,
                    ))
                });
            due = sum;
        }
    }
    Json::obj([
        ("contract", Json::Int(i64::from(p.contract))),
        ("buy", dec(p.buy)),
        ("sell", dec(p.sell)),
        ("set", dec(p.set)),
        ("live", Json::Bool(live)),
        ("settled", Json::Bool(!live)),
        ("owed", dec(owed)),
        ("due", due.map_or(Json::Null, dec)),
    ])
}

fn stake_json(s: &Stake) -> Json {
    Json::obj([
        ("staked", dec(s.staked)),
        ("leaving", dec(s.leaving)),
        ("leaveDay", Json::Int(s.leave_day as i64)),
        ("months", Json::Int(i64::from(s.months))),
        ("lockEndDay", Json::Int(s.lock_end_day as i64)),
    ])
}

impl Session {
    /// Ask for the market's leaves with every block, or stop. The page subscribes again after.
    pub fn market(&mut self, on: bool) {
        self.island.on = on;
        if !on {
            // What is kept is only ever compared with the block before: it is stale at once.
            self.island.stake = None;
        }
    }

    /// The leaves of the market to watch now.
    pub(super) fn island_keys(&self) -> Vec<Vec<u8>> {
        if self.island.on {
            vec![
                globals_key(),
                stake_key(&self.address),
                forward_key(),
                position_key(&self.address),
            ]
        } else {
            Vec::new()
        }
    }

    /// Open a position in the forward: post `mine`, and take nothing unless it gives at least
    /// `least` shares of `side` (GDD 9.5). Signed by the key that signs play.
    pub fn fwd_open(&mut self, side: Side, mine: u128, least: u128, nonce: u64) -> Signed {
        let body = TxBody::FwdOpen { side, mine, least };
        self.sign(nonce, Call::Kernel(body), "trade", nonce)
    }

    /// Close `shares` of `side`, and take nothing unless it gives at least `least` MINE.
    pub fn fwd_close(&mut self, side: Side, shares: u128, least: u128, nonce: u64) -> Signed {
        let body = TxBody::FwdClose {
            side,
            shares,
            least,
        };
        self.sign(nonce, Call::Kernel(body), "close", nonce)
    }

    /// Open the MINE/USDC listing at the signed expected fill.
    pub fn perp_open(
        &mut self,
        side: Side,
        margin: u128,
        leverage: u32,
        expect: u128,
        nonce: u64,
    ) -> Signed {
        let side = match side {
            Side::Buy => FillSide::Long,
            Side::Sell => FillSide::Short,
        };
        let body = TxBody::Perp {
            call: PerpUserCall::Open {
                market: ProductId(1),
                side,
                margin,
                leverage,
                expect: Some(expect),
            },
        };
        self.sign(nonce, Call::Kernel(body), "perp-open", nonce)
    }

    /// Close the specified position at the signed expected fill.
    pub fn perp_close(&mut self, obligation: u64, expect: u128, nonce: u64) -> Signed {
        let body = TxBody::Perp {
            call: PerpUserCall::Close {
                obligation,
                expect: Some(expect),
            },
        };
        self.sign(nonce, Call::Kernel(body), "perp-close", nonce)
    }

    /// Trade the genesis MEME curve at a minimum acceptable output.
    pub fn meme_swap(&mut self, side: Side, amount: u128, min_out: u128, nonce: u64) -> Signed {
        self.sign(
            nonce,
            Call::Kernel(TxBody::MemeSwap {
                side,
                amount,
                min_out,
            }),
            "meme-swap",
            nonce,
        )
    }

    /// Take what the forward owes the account.
    pub fn fwd_claim(&mut self, nonce: u64) -> Signed {
        self.sign(nonce, Call::Kernel(TxBody::FwdClaim), "collect", nonce)
    }

    /// Stake MINE. During incubation a stake has no term (GDD 9.6).
    pub fn stake(&mut self, amount: u128, nonce: u64) -> Signed {
        let body = TxBody::Stake { amount, months: 0 };
        self.sign_owner(nonce, Call::Kernel(body), "stake", nonce)
    }

    /// Give notice to withdraw part of the stake.
    pub fn unstake(&mut self, amount: u128, nonce: u64) -> Signed {
        let body = TxBody::Unstake { amount };
        self.sign_owner(nonce, Call::Kernel(body), "unstake", nonce)
    }

    /// What opening a position with `mine` would give at the pool as last proven, by the
    /// kernel's own arithmetic: `{"fee","cost","shares","price","height"}`, where `price` is
    /// what the pool would show after. None before a pool is proven or the rules are checked,
    /// or where the offer mints no whole set. Another trade before it changes the answer.
    pub fn fwd_quote(&self, side: Side, mine: u128) -> Option<Json> {
        let (height, f, _) = self.island.forward.as_ref()?;
        let o = forward::open(
            f.pool_buy,
            f.pool_sell,
            f.set,
            side,
            mine,
            self.island.fee_bps?,
        )?;
        Some(Json::obj([
            ("fee", dec(o.fee)),
            ("cost", dec(o.cost)),
            ("shares", dec(o.shares)),
            (
                "price",
                dec(forward::price_of(f.floor, o.pool_buy, o.pool_sell)),
            ),
            ("height", Json::Int(*height as i64)),
        ]))
    }

    /// What closing `shares` would give at the pool as last proven:
    /// `{"gross","fee","out","price","height"}`.
    pub fn fwd_quote_close(&self, side: Side, shares: u128) -> Option<Json> {
        let (height, f, _) = self.island.forward.as_ref()?;
        let c = forward::close(
            f.pool_buy,
            f.pool_sell,
            f.set,
            side,
            shares,
            self.island.fee_bps?,
        )?;
        Some(Json::obj([
            ("gross", dec(c.gross)),
            ("fee", dec(c.fee)),
            ("out", dec(c.gross - c.fee)),
            (
                "price",
                dec(forward::price_of(f.floor, c.pool_buy, c.pool_sell)),
            ),
            ("height", Json::Int(*height as i64)),
        ]))
    }

    /// What `shares` of `side` in the open contract are paid if it settles at `price`, by the
    /// kernel's rule. None before the forward is proven.
    pub fn fwd_pay(&self, side: Side, shares: u128, price: u128) -> Option<u128> {
        let (_, f, _) = self.island.forward.as_ref()?;
        shares.checked_mul(f.set)?;
        Some(match side {
            Side::Buy => forward::buy_pay(shares, f.set, f.floor, price),
            Side::Sell => forward::sell_pay(shares, f.set, f.floor, price),
        })
    }

    /// The account's shares as proven in the block before `height` and in it, if both were.
    pub(super) fn island_position_moved(
        &self,
        height: u64,
    ) -> Option<(Option<Position>, Option<Position>)> {
        let (h0, before) = self.island.position_before?;
        let (h1, after) = self.island.position?;
        (h0 + 1 == height && h1 == height).then_some((before, after))
    }

    /// The stake as proven at `height`, if it was.
    pub(super) fn island_stake_at(&self, height: u64) -> Option<Stake> {
        self.island
            .stake
            .filter(|(h, _)| *h == height)
            .map(|(_, s)| s)
    }

    /// Read the market's leaves a block message proves. Returns the stake as it was proven in
    /// the block before this one, for the verdicts.
    pub(super) fn island_check(
        &mut self,
        height: u64,
        message: &Json,
        out: &mut Checked,
    ) -> Option<Stake> {
        let before = self
            .island
            .stake
            .filter(|(h, _)| h + 1 == height)
            .map(|(_, s)| s);
        let mut said = Vec::new();
        match self.watched(height, &globals_key(), message) {
            Some(Ok(Some(leaf))) => match kcodec::read_market(&leaf) {
                // The leaf carries its own height: one proven under this root is this block's.
                Some(m) if m.height == height => {
                    if let Some(rv) = kcodec::read_rules_version(&leaf) {
                        self.note_rules_version(height, rv);
                    }
                    self.island.market = Some(m);
                    said.push(("market", market_json(&m)));
                }
                _ => out.faults.push("the market's leaf does not read".into()),
            },
            Some(Ok(None)) => out.faults.push("the market's leaf is absent".into()),
            Some(Err(())) => out.faults.push("the market's proof does not hold".into()),
            None => {}
        }
        match self.watched(height, &stake_key(&self.address), message) {
            Some(Ok(leaf)) => match leaf.as_deref().map(kcodec::read_stake) {
                None => self.island.stake = Some((height, Stake::default())),
                Some(Some(stake)) => self.island.stake = Some((height, stake)),
                Some(None) => out.faults.push("the stake's leaf does not read".into()),
            },
            Some(Err(())) => out.faults.push("the stake's proof does not hold".into()),
            None => {}
        }
        if let Some((_, stake)) = self.island.stake.filter(|(h, _)| *h == height) {
            said.push(("stake", stake_json(&stake)));
        }
        match self.watched(height, &forward_key(), message) {
            Some(Ok(Some(leaf))) => match kcodec::read_forward(&leaf) {
                Some((f, rewards)) => self.island.forward = Some((height, f, rewards)),
                None => out.faults.push("the forward's leaf does not read".into()),
            },
            // A chain with no forward has no such leaf.
            Some(Ok(None)) => self.island.forward = None,
            Some(Err(())) => out.faults.push("the forward's proof does not hold".into()),
            None => {}
        }
        match self.watched(height, &position_key(&self.address), message) {
            Some(Ok(leaf)) => match leaf.as_deref().map(kcodec::read_position) {
                None => {
                    self.island.position_before = self.island.position;
                    self.island.position = Some((height, None));
                }
                Some(Some(position)) => {
                    self.island.position_before = self.island.position;
                    self.island.position = Some((height, Some(position)));
                }
                Some(None) => out.faults.push("the position's leaf does not read".into()),
            },
            Some(Err(())) => out.faults.push("the position's proof does not hold".into()),
            None => {}
        }
        let proven = self
            .island
            .forward
            .as_ref()
            .filter(|(h, _, _)| *h == height);
        if let Some((_, f, rewards)) = proven {
            said.push(("forward", forward_json(height, f, *rewards)));
        }
        if let Some((_, position)) = self.island.position.filter(|(h, _)| *h == height) {
            let json =
                position.map_or(Json::Null, |p| position_json(&p, proven.map(|(_, f, _)| f)));
            said.push(("position", json));
        }
        if !said.is_empty() {
            out.island = Some(Json::obj(said));
        }
        before
    }
}

/// How a swap, a stake or a notice to unstake fared, from proven state: the account and the
/// stake as proven in the block before and in this one. It is decided only when the
/// transaction is this account's only one in the block, so that nothing else the account
/// asked for moved the same balances; when it cannot be decided, the gateway's receipt is
/// passed on, marked as not proven.
///
/// - A swap was carried out if what it sold fell by exactly the amount and what it bought rose
///   by at least its least. It was not if neither balance moved: refused, or its least not met.
/// - A stake was made if the stake rose by exactly the amount; a notice was given if the stake
///   fell and what is leaving rose by exactly the amount. Neither moved: refused.
pub(super) fn verdict(
    body: &TxBody,
    alone: bool,
    account: Option<(AccountHead, AccountHead)>,
    stake: Option<(Stake, Stake)>,
    position: Option<(Option<Position>, Option<Position>)>,
    said: Option<bool>,
) -> (&'static str, Option<bool>, bool) {
    let shares = |p: Option<Position>, side: Side| {
        p.map_or(0, |p| match side {
            Side::Buy => p.buy,
            Side::Sell => p.sell,
        })
    };
    match *body {
        TxBody::MemeSwap { .. } => ("meme-swap", said, false),
        TxBody::Perp { ref call } => {
            let kind = match call {
                PerpUserCall::Open { .. } => "perp-open",
                PerpUserCall::Close { .. } => "perp-close",
                _ => "perp",
            };
            (kind, said, false)
        }
        // A position opened: the account's ordinary MINE fell and its shares changed (shares
        // of the side opened rose, or shares of the other side, paired with them, fell). A
        // refusal moved neither.
        TxBody::FwdOpen { .. } => {
            let moved = account
                .zip(position)
                .filter(|_| alone)
                .and_then(|((a, b), (was, now))| {
                    if was != now {
                        Some(true)
                    } else if a.mine == b.mine {
                        Some(false)
                    } else {
                        None
                    }
                });
            match moved {
                Some(ok) => ("trade", Some(ok), true),
                None => ("trade", said, false),
            }
        }
        // Shares closed: the side fell by exactly the shares and the MINE rose.
        TxBody::FwdClose {
            side, shares: n, ..
        } => {
            let moved = account
                .zip(position)
                .filter(|_| alone)
                .and_then(|((a, b), (was, now))| {
                    if shares(was, side).checked_sub(shares(now, side)) == Some(n)
                        && n > 0
                        && b.mine > a.mine
                    {
                        Some(true)
                    } else if was == now && a.mine == b.mine {
                        Some(false)
                    } else {
                        None
                    }
                });
            match moved {
                Some(ok) => ("close", Some(ok), true),
                None => ("close", said, false),
            }
        }
        // A claim: carried out if the position changed (paid and gone, or its set brought down
        // to the contract's) and the MINE rose. A claim with nothing owed moves nothing and is
        // the gateway's to report.
        TxBody::FwdClaim => {
            let moved = account
                .zip(position)
                .filter(|_| alone)
                .and_then(|((a, b), (was, now))| (was != now && b.mine > a.mine).then_some(true));
            match moved {
                Some(ok) => ("collect", Some(ok), true),
                None => ("collect", said, false),
            }
        }
        TxBody::Swap {
            sell,
            amount,
            min_out,
        } => {
            let moved = account.filter(|_| alone).and_then(|(a, b)| {
                let (sold, bought) = match sell {
                    Asset::Mine => ((a.mine, b.mine), (a.embers, b.embers)),
                    Asset::Ember => ((a.embers, b.embers), (a.mine, b.mine)),
                };
                let got = bought.1.checked_sub(bought.0)?;
                if sold.0.checked_sub(sold.1) == Some(amount) && got > 0 && got >= min_out {
                    Some(true)
                } else if sold.0 == sold.1 && got == 0 {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("swap", Some(ok), true),
                None => ("swap", said, false),
            }
        }
        TxBody::Stake { amount, .. } => {
            let moved = stake.filter(|_| alone).and_then(|(a, b)| {
                if b.staked.checked_sub(a.staked) == Some(amount) {
                    Some(true)
                } else if a == b {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("stake", Some(ok), true),
                None => ("stake", said, false),
            }
        }
        TxBody::Unstake { amount } => {
            let moved = stake.filter(|_| alone).and_then(|(a, b)| {
                if a.staked.checked_sub(b.staked) == Some(amount)
                    && b.leaving.checked_sub(a.leaving) == Some(amount)
                {
                    Some(true)
                } else if a == b {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("unstake", Some(ok), true),
                None => ("unstake", said, false),
            }
        }
        // A transfer of MINE, a tip among them, was carried out if the account's ordinary MINE
        // fell by exactly the amount, and was not if it did not move.
        TxBody::Transfer {
            asset: Asset::Mine,
            amount,
            ..
        } => {
            let moved = account.filter(|_| alone).and_then(|(a, b)| {
                if a.mine.checked_sub(b.mine) == Some(amount) {
                    Some(true)
                } else if a.mine == b.mine {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("transfer", Some(ok), true),
                None => ("transfer", said, false),
            }
        }
        // A session key's authorisation and revocation move no balance: how they fared is the
        // gateway's receipt, and the account's keys leaf is where it is read from proven state.
        TxBody::Authorise { .. } => ("authorise", said, false),
        TxBody::RevokeKey { .. } => ("revoke", said, false),
        _ => ("transfer", said, false),
    }
}
