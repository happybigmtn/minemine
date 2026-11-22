//! The forward's trades, as this gateway saw them in the blocks it followed: the market's most
//! recent trades for everyone, and an account's own record of what it put in and took out
//! (`docs/build/TRADE-FDV.md`).
//!
//! This is the gateway's own arithmetic over the kernel's `FwdTraded` and `FwdPaid` effects, as
//! `social` is over the tables' events: no proof covers it, and a page says so. It starts at the
//! first block this gateway saw (`since`). A page holds an account's record to what it has
//! proven: the shares the record says the account holds in the open contract must be the shares
//! its proven position holds, or the record is missing a trade and is not shown.
//!
//! Read-only: it reads effects and the state after a block, and changes nothing.
use crate::hub::num;
use mine_core::{hex, Json};
use mine_kernel::{
    biz::PoolState, forward::fill_price, perp::PerpUnderlier, AccountId, Amount, Effect, MmVenue,
    RuleAccount, Side, SpotAsset, State, PERP_BUSINESS_ID,
};
use mine_node::{app::Published, exec::Note};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

/// How many of the market's trades are kept for everyone.
pub const RECENT: usize = 40;
/// How many of an account's own trades are kept for it.
pub const OWN: usize = 20;

/// Where a block left the chain: what each trade in it is stamped with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    /// The block's height.
    pub height: u64,
    /// Its time, in the chain's milliseconds.
    pub time_ms: u64,
    /// The forward's open (or last) contract after it.
    pub contract: u32,
    /// The MINE of one share's set after it.
    pub set: Amount,
}

impl At {
    /// Where the state after a block stands.
    pub fn of(s: &State) -> At {
        At {
            height: s.height,
            time_ms: s.time_ms,
            contract: s.forward.contract,
            set: s.forward.set,
        }
    }
}

/// One trade with the forward's pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trade {
    /// When, in the chain's milliseconds.
    pub time_ms: u64,
    /// The block it was made in.
    pub height: u64,
    /// The contract it was made in.
    pub contract: u32,
    /// Who traded; `None` is the forward's bank.
    pub who: Option<AccountId>,
    /// The side of the shares.
    pub side: Side,
    /// Opened with MINE, or closed for MINE.
    pub opened: bool,
    /// The MINE that went into sets or came out of them, before the fee.
    pub mine: Amount,
    /// The fee, to the maker.
    pub fee: Amount,
    /// The shares opened or closed.
    pub shares: Amount,
    /// The trade's own price, as the kernel's `fill_price` reckons it: 10^-12 USDC for one MINE.
    pub price: Option<Amount>,
}

/// An account's record: what it put into the forward and what it took out, all contracts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Book {
    /// Its trades counted.
    pub trades: u32,
    /// MINE that left its balance for the forward: each opening's sets and fee.
    pub posted: Amount,
    /// MINE that came back by a trade: each close's sets less the fee, and the sets an opening
    /// paid back at once where it met shares of the other side.
    pub back: Amount,
    /// MINE the forward paid it: a settlement, or a step of the floor.
    pub paid: Amount,
    /// The fees it paid, in all.
    pub fees: Amount,
    /// The shares it holds as the record counts them: `(contract, buy, sell)`.
    pub held: (u32, Amount, Amount),
    /// Its last trades, oldest first.
    pub last: VecDeque<Trade>,
}

/// One rule-bound MM rebalancing guard action observed in a finalized block (D-307).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuardAction {
    /// Block timestamp in chain milliseconds.
    pub time_ms: u64,
    /// Block height.
    pub height: u64,
    /// Passive AMM venue rebalanced.
    pub venue: MmVenue,
    /// True if buying base asset against a downward spike.
    pub buy_base: bool,
    /// MINE leg size.
    pub mine_amount: Amount,
    /// Counter-asset leg size.
    pub token_amount: Amount,
    /// Price before guard trade.
    pub price_before: Amount,
    /// Price after guard trade.
    pub price_after: Amount,
    /// Rolling window anchor price.
    pub anchor_price: Amount,
    /// Cumulative window budget used after this trade.
    pub window_used: Amount,
    /// Per-window budget ceiling.
    pub window_budget: Amount,
    /// Whether an open PERP liquidation cluster triggered the tighter band.
    pub near_liquidation: bool,
}

/// Everything the gateway has counted.
#[derive(Debug, Default)]
pub struct Ledger {
    /// The first height counted.
    pub since: Option<u64>,
    /// The market's last trades, oldest first.
    pub recent: VecDeque<Trade>,
    /// Each account's record.
    pub books: BTreeMap<AccountId, Book>,
    /// Recent rule-bound MM rebalancing guard actions, oldest first.
    pub guard_actions: VecDeque<GuardAction>,
}

impl Ledger {
    /// Take a final block: its trades with the pool and what the forward paid. `at` is where
    /// the block left the chain, whose contract and set every trade in it was made at (a step
    /// of the floor or a new contract happen at the head of a block, before its transactions).
    pub fn observe(&mut self, notes: &[Note], at: At) {
        self.since.get_or_insert(at.height);
        let (contract, set) = (at.contract, at.set);
        for note in notes {
            match note {
                Note::Kernel(Effect::FwdTraded {
                    account,
                    side,
                    opened,
                    mine,
                    shares,
                    fee,
                }) => {
                    let trade = Trade {
                        time_ms: at.time_ms,
                        height: at.height,
                        contract,
                        who: *account,
                        side: *side,
                        opened: *opened,
                        mine: *mine,
                        fee: *fee,
                        shares: *shares,
                        price: fill_price(*side, *shares, set, *mine),
                    };
                    if self.recent.len() >= RECENT {
                        self.recent.pop_front();
                    }
                    self.recent.push_back(trade);
                    if let Some(who) = account {
                        self.books.entry(*who).or_default().take(trade, set);
                    }
                }
                Note::Kernel(Effect::FwdPaid { account, mine }) => {
                    let book = self.books.entry(*account).or_default();
                    book.paid = book.paid.saturating_add(*mine);
                }
                Note::Kernel(Effect::MmGuardRebalanced {
                    venue,
                    buy_base,
                    mine_amount,
                    token_amount,
                    price_before,
                    price_after,
                    anchor_price,
                    window_used,
                    window_budget,
                    near_liquidation,
                }) => {
                    if self.guard_actions.len() >= RECENT {
                        self.guard_actions.pop_front();
                    }
                    self.guard_actions.push_back(GuardAction {
                        time_ms: at.time_ms,
                        height: at.height,
                        venue: *venue,
                        buy_base: *buy_base,
                        mine_amount: *mine_amount,
                        token_amount: *token_amount,
                        price_before: *price_before,
                        price_after: *price_after,
                        anchor_price: *anchor_price,
                        window_used: *window_used,
                        window_budget: *window_budget,
                        near_liquidation: *near_liquidation,
                    });
                }
                _ => {}
            }
        }
    }

    /// The `trades` read: the market's recent trades, newest first, and an account's own record
    /// when one is named.
    pub fn answer(&self, height: u64, time_ms: u64, who: Option<AccountId>) -> Json {
        Json::obj([
            ("t", Json::from("trades")),
            ("height", num(height)),
            ("timeMs", num(time_ms)),
            ("since", self.since.map_or(Json::Null, num)),
            (
                "recent",
                Json::Arr(self.recent.iter().rev().map(trade_json).collect()),
            ),
            (
                "you",
                who.map_or(Json::Null, |w| {
                    book_json(&self.books.get(&w).cloned().unwrap_or_default())
                }),
            ),
        ])
    }
}

impl Book {
    /// One of its trades, at the contract's set.
    fn take(&mut self, t: Trade, set: Amount) {
        self.trades = self.trades.saturating_add(1);
        self.fees = self.fees.saturating_add(t.fee);
        // Shares of a contract that has since settled were paid when this one was made.
        if self.held.0 != t.contract {
            self.held = (t.contract, 0, 0);
        }
        let (_, buy, sell) = &mut self.held;
        let same = match t.side {
            Side::Buy => &mut *buy,
            Side::Sell => &mut *sell,
        };
        if t.opened {
            self.posted = self.posted.saturating_add(t.mine.saturating_add(t.fee));
            *same = same.saturating_add(t.shares);
            // A Buy share and a Sell share held together are a set, paid back at once.
            let pairs = (*buy).min(*sell);
            *buy -= pairs;
            *sell -= pairs;
            self.back = self.back.saturating_add(pairs.saturating_mul(set));
        } else {
            self.back = self.back.saturating_add(t.mine.saturating_sub(t.fee));
            *same = same.saturating_sub(t.shares);
        }
        if self.last.len() >= OWN {
            self.last.pop_front();
        }
        self.last.push_back(t);
    }
}

fn side_word(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn trade_json(t: &Trade) -> Json {
    Json::obj([
        ("timeMs", num(t.time_ms)),
        ("height", num(t.height)),
        ("contract", num(t.contract)),
        ("who", t.who.map_or(Json::Null, |a| Json::from(hex(&a.0)))),
        ("side", Json::from(side_word(t.side))),
        ("opened", Json::Bool(t.opened)),
        ("mine", Json::from(t.mine.to_string())),
        ("fee", Json::from(t.fee.to_string())),
        ("shares", Json::from(t.shares.to_string())),
        (
            "price",
            t.price.map_or(Json::Null, |p| Json::from(p.to_string())),
        ),
    ])
}

fn book_json(b: &Book) -> Json {
    Json::obj([
        ("trades", num(b.trades)),
        ("posted", Json::from(b.posted.to_string())),
        ("back", Json::from(b.back.to_string())),
        ("paid", Json::from(b.paid.to_string())),
        ("fees", Json::from(b.fees.to_string())),
        (
            "held",
            Json::obj([
                ("contract", num(b.held.0)),
                ("buy", Json::from(b.held.1.to_string())),
                ("sell", Json::from(b.held.2.to_string())),
            ]),
        ),
        (
            "last",
            Json::Arr(b.last.iter().rev().map(trade_json).collect()),
        ),
    ])
}

/// What the gateway keeps for the `trades` read.
#[derive(Default)]
pub struct Trades {
    ledger: Mutex<Ledger>,
}

impl Trades {
    /// A block is final: count its trades.
    pub fn observe(&self, published: &Published) {
        self.ledger
            .lock()
            .unwrap()
            .observe(&published.outcome.notes, At::of(&published.chain.kernel));
    }

    /// The `trades` read.
    pub fn answer(&self, s: &State, who: Option<AccountId>) -> Json {
        self.ledger.lock().unwrap().answer(s.height, s.time_ms, who)
    }

    /// The `forwardHouse` read: bankruptcy-remote telemetry for the NDF/TRADE house vault
    /// (backing, reserved exposure, claims queue length/total/next-to-pay, lifecycle status, and
    /// leaf keys for light-client proofs and the CHAIN explorer indexer).
    pub fn forward_house(&self, s: &State) -> Json {
        let f = &s.forward;
        let head = f.queue_head;
        let snap = mine_kernel::forward::vault_snapshot(s);
        let entry_json = |entry: u64, q: &mine_kernel::Queued| {
            Json::obj([
                ("entry", Json::from(entry.to_string())),
                ("account", Json::from(hex(&q.account.0))),
                ("owed", Json::from(q.owed.to_string())),
                ("round", Json::from(q.round.to_string())),
                (
                    "place",
                    Json::from((entry - head.min(entry) + 1).to_string()),
                ),
                (
                    "key",
                    Json::from(hex(&mine_node::exec::fwd_queue_key(entry))),
                ),
            ])
        };
        let queue: Vec<Json> = s
            .fwd_queue
            .iter()
            .take(crate::casino::QUEUE_LISTED)
            .map(|(entry, q)| entry_json(*entry, q))
            .collect();
        let next_to_pay = snap
            .next_to_pay
            .map_or(Json::Null, |(entry, q)| entry_json(entry, &q));
        Json::obj([
            ("t", Json::from("forwardHouse")),
            ("role", Json::from("passive_amm")),
            ("height", num(s.height)),
            ("timeMs", Json::from(s.time_ms.to_string())),
            ("status", Json::from(snap.status.as_str())),
            (
                "backing",
                Json::from(mine_kernel::forward::total_backing(f).to_string()),
            ),
            ("maker", Json::from(f.maker.to_string())),
            ("poolIn", Json::from(f.pool_in.to_string())),
            ("bankMine", Json::from(f.bank.mine.to_string())),
            (
                "equity",
                Json::from(mine_kernel::forward::equity(s).to_string()),
            ),
            (
                "capacity",
                Json::from(mine_kernel::forward::capacity(s).to_string()),
            ),
            ("reserved", Json::from(snap.reserved.to_string())),
            ("openProfit", Json::from(f.open_profit.to_string())),
            ("openObligations", num(s.fwd_obligations.len())),
            ("allocation", Json::from(f.vault_allocation.to_string())),
            ("income", Json::from(f.vault_income.to_string())),
            ("paid", Json::from(f.vault_paid.to_string())),
            ("distributed", Json::from(f.vault_distributed.to_string())),
            ("queueDebt", Json::from(snap.queue_debt.to_string())),
            ("queueHead", Json::from(f.queue_head.to_string())),
            ("queueTail", Json::from(f.queue_tail.to_string())),
            ("queueLength", Json::from(snap.queue_len.to_string())),
            ("nextToPay", next_to_pay),
            ("queue", Json::Arr(queue)),
            ("queued", num(s.fwd_queue.len())),
            (
                "forwardKey",
                Json::from(hex(&mine_node::exec::forward_key())),
            ),
        ])
    }

    /// The `perpHouse` read (D-307): bankruptcy-remote telemetry for the sole trading house
    /// (`PERP_BUSINESS_ID`, 35M MINE genesis vault, 1:1 PERP issuance on loss, FIFO claims queue,
    /// and admitted NDF + SPOT perp markets).
    pub fn perp_house(&self, s: &State) -> Json {
        let pool = s.biz_pools.get(&PERP_BUSINESS_ID);
        let pool_key = hex(&mine_node::exec::biz_key(PERP_BUSINESS_ID, b'l', &[]));
        let markets: Vec<Json> = s
            .perp_markets
            .iter()
            .filter(|(_, m)| m.business == PERP_BUSINESS_ID)
            .map(|(pid, m)| {
                let source = match m.source {
                    PerpUnderlier::Ndf => "ndf".to_owned(),
                    PerpUnderlier::Spot(a) => format!("spot:{}", spot_asset_label(a)),
                };
                Json::obj([
                    ("product", num(pid.0)),
                    ("underlier", num(m.underlier)),
                    ("source", Json::from(source)),
                    ("state", Json::from(format!("{:?}", m.state))),
                    ("liveContract", num(m.live_contract)),
                    ("oiLong", Json::from(m.oi_long.to_string())),
                    ("oiShort", Json::from(m.oi_short.to_string())),
                    ("worstSum", Json::from(m.worst_sum.to_string())),
                    ("positions", num(m.positions)),
                    ("maxLeverage", num(m.manifest.max_leverage)),
                    (
                        "lastMark",
                        m.last_mark.map_or(Json::Null, |mk| {
                            Json::obj([
                                ("price", Json::from(mk.price.to_string())),
                                ("height", num(mk.height)),
                            ])
                        }),
                    ),
                ])
            })
            .collect();
        let Some(p) = pool else {
            return Json::obj([
                ("t", Json::from("perpHouse")),
                ("businessId", num(PERP_BUSINESS_ID.0)),
                ("height", num(s.height)),
                ("timeMs", Json::from(s.time_ms.to_string())),
                ("active", Json::Bool(false)),
                ("status", Json::from("uninitialized")),
                ("perpPoolKey", Json::from(pool_key)),
                ("markets", Json::Arr(markets)),
            ]);
        };
        let status = match p.manifest.lifecycle.state {
            PoolState::Proposed => "proposed",
            PoolState::Qualified => "qualified",
            PoolState::Active => "active",
            PoolState::AdmissionPaused => "paused",
            PoolState::WindingDown => "winding_down",
            PoolState::Retired => "retired",
        };
        let head = p.queue_head;
        let queue_len = p.queue_tail.saturating_sub(p.queue_head);
        let entry_json = |entry: u64, q: &mine_kernel::biz::PoolQueued| {
            Json::obj([
                ("entry", Json::from(entry.to_string())),
                ("account", Json::from(hex(&q.account.0))),
                ("owed", Json::from(q.owed.to_string())),
                ("obligation", Json::from(q.obligation.to_string())),
                (
                    "place",
                    Json::from((entry - head.min(entry) + 1).to_string()),
                ),
                (
                    "key",
                    Json::from(hex(&mine_node::exec::biz_key(
                        PERP_BUSINESS_ID,
                        b'q',
                        &entry.to_be_bytes(),
                    ))),
                ),
            ])
        };
        let queue: Vec<Json> = s
            .biz_queue
            .iter()
            .filter(|((b, _), _)| *b == PERP_BUSINESS_ID)
            .take(crate::casino::QUEUE_LISTED)
            .map(|((_, entry), q)| entry_json(*entry, q))
            .collect();
        let next_to_pay = s
            .biz_queue
            .get(&(PERP_BUSINESS_ID, head))
            .map_or(Json::Null, |q| entry_json(head, q));
        Json::obj([
            ("t", Json::from("perpHouse")),
            ("businessId", num(PERP_BUSINESS_ID.0)),
            ("height", num(s.height)),
            ("timeMs", Json::from(s.time_ms.to_string())),
            (
                "active",
                Json::Bool(p.manifest.lifecycle.state == PoolState::Active),
            ),
            ("status", Json::from(status)),
            ("backing", Json::from(p.backing.to_string())),
            ("allocation", Json::from(p.allocation.to_string())),
            ("won", Json::from(p.won.to_string())),
            ("paid", Json::from(p.paid.to_string())),
            ("committed", Json::from(p.committed.to_string())),
            ("claimed", Json::from(p.claimed.to_string())),
            ("escrowOpen", Json::from(p.escrow_open.to_string())),
            ("reserved", Json::from(p.exposure_open.to_string())),
            ("exposureOpen", Json::from(p.exposure_open.to_string())),
            ("claimsUnpaid", Json::from(p.claims_unpaid.to_string())),
            ("payablesUnpaid", Json::from(p.payables_unpaid.to_string())),
            ("queueDebt", Json::from(p.queue_debt.to_string())),
            ("queueHead", Json::from(p.queue_head.to_string())),
            ("queueTail", Json::from(p.queue_tail.to_string())),
            ("queueLength", Json::from(queue_len.to_string())),
            ("nextToPay", next_to_pay),
            ("queue", Json::Arr(queue)),
            ("eligiblePerp", Json::from(p.supply.to_string())),
            ("issuedPerp", Json::from(p.issued.to_string())),
            ("index", Json::from(p.index.to_string())),
            (
                "floor",
                Json::from(p.manifest.distribution_rule.floor.to_string()),
            ),
            ("perpPoolKey", Json::from(pool_key)),
            ("markets", Json::Arr(markets)),
        ])
    }

    /// The `mmGuard` read (D-307): rule-bound market-maker rebalancing guard status, budget,
    /// thresholds, per-venue anchors, spot inventory, and recent observed rebalances.
    pub fn mm_guard(&self, s: &State) -> Json {
        let gp = &s.params.mm_guard;
        let g = &s.mm_guard;
        let balance = s.rule_balance(RuleAccount::MarketMaker);
        let remaining = gp.window_budget_mine.saturating_sub(g.window_used);
        let spot_inventory: Vec<Json> = g
            .spot_inventory
            .iter()
            .map(|(asset, amt)| {
                Json::obj([
                    ("asset", Json::from(spot_asset_label(*asset))),
                    ("amount", Json::from(amt.to_string())),
                ])
            })
            .collect();
        let venues: Vec<Json> = g
            .venues
            .iter()
            .map(|(venue, vs)| {
                Json::obj([
                    ("venue", Json::from(mm_venue_label(*venue))),
                    ("anchorPrice", Json::from(vs.anchor_price.to_string())),
                    ("anchorWindow", num(vs.anchor_window)),
                    ("lastRebalanceHeight", num(vs.last_rebalance_height)),
                    ("actions", num(vs.actions)),
                    ("volumeMine", Json::from(vs.volume_mine.to_string())),
                ])
            })
            .collect();
        let recent: Vec<Json> = self
            .ledger
            .lock()
            .unwrap()
            .guard_actions
            .iter()
            .rev()
            .map(guard_action_json)
            .collect();
        Json::obj([
            ("t", Json::from("mmGuard")),
            ("height", num(s.height)),
            ("timeMs", Json::from(s.time_ms.to_string())),
            ("enabled", Json::Bool(gp.enabled)),
            ("balance", Json::from(balance.to_string())),
            ("window", num(g.window)),
            ("windowUsed", Json::from(g.window_used.to_string())),
            ("windowRemaining", Json::from(remaining.to_string())),
            ("totalActions", num(g.total_actions)),
            (
                "totalVolumeMine",
                Json::from(g.total_volume_mine.to_string()),
            ),
            ("ndfBuy", Json::from(g.ndf_buy.to_string())),
            ("ndfSell", Json::from(g.ndf_sell.to_string())),
            ("spotInventory", Json::Arr(spot_inventory)),
            ("venues", Json::Arr(venues)),
            (
                "params",
                Json::obj([
                    ("windowBlocks", num(gp.window_blocks)),
                    ("thresholdBps", num(gp.threshold_bps)),
                    ("liqClusterThresholdBps", num(gp.liq_cluster_threshold_bps)),
                    ("liqClusterBandBps", num(gp.liq_cluster_band_bps)),
                    (
                        "windowBudgetMine",
                        Json::from(gp.window_budget_mine.to_string()),
                    ),
                    ("maxTradeMine", Json::from(gp.max_trade_mine.to_string())),
                    ("cooldownBlocks", num(gp.cooldown_blocks)),
                ]),
            ),
            (
                "mmGuardKey",
                Json::from(hex(&mine_node::exec::mm_guard_key())),
            ),
            ("recent", Json::Arr(recent)),
        ])
    }
}

fn spot_asset_label(asset: SpotAsset) -> String {
    match asset {
        SpotAsset::Edge => "EDGE".to_owned(),
        SpotAsset::Biz(mine_kernel::BusinessId(2)) => "RAKE".to_owned(),
        SpotAsset::Biz(mine_kernel::BusinessId(3)) => "MYTH".to_owned(),
        a if a == SpotAsset::PERP => "PERP".to_owned(),
        SpotAsset::Biz(b) => format!("BIZ{}", b.0),
    }
}

fn mm_venue_label(venue: MmVenue) -> String {
    match venue {
        MmVenue::Ndf => "NDF".to_owned(),
        MmVenue::Spot(a) => format!("SPOT:{}/MINE", spot_asset_label(a)),
    }
}

fn guard_action_json(a: &GuardAction) -> Json {
    Json::obj([
        ("timeMs", num(a.time_ms)),
        ("height", num(a.height)),
        ("venue", Json::from(mm_venue_label(a.venue))),
        ("buyBase", Json::Bool(a.buy_base)),
        ("mineAmount", Json::from(a.mine_amount.to_string())),
        ("tokenAmount", Json::from(a.token_amount.to_string())),
        ("priceBefore", Json::from(a.price_before.to_string())),
        ("priceAfter", Json::from(a.price_after.to_string())),
        ("anchorPrice", Json::from(a.anchor_price.to_string())),
        ("windowUsed", Json::from(a.window_used.to_string())),
        ("windowBudget", Json::from(a.window_budget.to_string())),
        ("nearLiquidation", Json::Bool(a.near_liquidation)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: AccountId = AccountId([1; 32]);
    const B: AccountId = AccountId([2; 32]);
    const SET: Amount = 2_000_000_000_000;

    fn traded(
        who: Option<AccountId>,
        side: Side,
        opened: bool,
        mine: Amount,
        shares: Amount,
        fee: Amount,
    ) -> Note {
        Note::Kernel(Effect::FwdTraded {
            account: who,
            side,
            opened,
            mine,
            shares,
            fee,
        })
    }

    fn state(contract: u32) -> At {
        At {
            height: 10,
            time_ms: 1_000,
            contract,
            set: SET,
        }
    }

    #[test]
    fn an_accounts_book_counts_what_went_in_what_came_out_and_what_it_holds() {
        let mut l = Ledger::default();
        let s = state(1);
        // A opens Buy: 10 sets and a fee of 0.25%, 14 shares back.
        l.observe(
            &[traded(Some(A), Side::Buy, true, 10 * SET, 14, SET / 40)],
            s,
        );
        // The bank and B trade too.
        l.observe(
            &[
                traded(None, Side::Sell, true, SET, 3, 0),
                traded(Some(B), Side::Sell, true, SET, 2, 0),
            ],
            s,
        );
        // A closes 4 of its Buy shares for 3 sets, less a fee.
        l.observe(
            &[traded(Some(A), Side::Buy, false, 3 * SET, 4, 3 * SET / 400)],
            s,
        );
        // The forward pays A for a step of the floor.
        l.observe(
            &[Note::Kernel(Effect::FwdPaid {
                account: A,
                mine: 7,
            })],
            s,
        );
        let a = &l.books[&A];
        assert_eq!(a.trades, 2);
        assert_eq!(a.posted, 10 * SET + SET / 40);
        assert_eq!(a.back, 3 * SET - 3 * SET / 400);
        assert_eq!(a.paid, 7);
        assert_eq!(a.held, (1, 10, 0));
        assert_eq!(l.recent.len(), 4);
        // Newest first, the bank named by nobody.
        let json = l.answer(10, 1_000, Some(A));
        let recent = json.get("recent").unwrap().as_arr().unwrap();
        assert_eq!(
            recent[0].get("who").unwrap().as_str(),
            Some(hex(&A.0)).as_deref()
        );
        assert!(recent[2].get("who").unwrap().is_null());
        let you = json.get("you").unwrap();
        assert_eq!(
            you.get("held").unwrap().get("buy").unwrap().as_str(),
            Some("10")
        );
        assert_eq!(you.get("last").unwrap().as_arr().unwrap().len(), 2);
        // Another account named that never traded has an empty book.
        let none = l.answer(10, 1_000, Some(AccountId([9; 32])));
        assert_eq!(
            none.get("you").unwrap().get("trades").unwrap().as_int(),
            Some(0)
        );
        assert_eq!(l.since, Some(10));
    }

    #[test]
    fn an_opening_against_shares_of_the_other_side_pays_the_pairs_back() {
        let mut l = Ledger::default();
        let s = state(1);
        l.observe(&[traded(Some(A), Side::Sell, true, SET, 5, 0)], s);
        l.observe(&[traded(Some(A), Side::Buy, true, SET, 8, 0)], s);
        let a = &l.books[&A];
        assert_eq!(a.held, (1, 3, 0));
        assert_eq!(a.back, 5 * SET);
    }

    #[test]
    fn shares_of_a_settled_contract_are_not_held_in_the_next() {
        let mut l = Ledger::default();
        l.observe(&[traded(Some(A), Side::Buy, true, SET, 5, 0)], state(1));
        l.observe(
            &[
                Note::Kernel(Effect::FwdPaid {
                    account: A,
                    mine: 9,
                }),
                traded(Some(A), Side::Sell, true, SET, 2, 0),
            ],
            state(2),
        );
        let a = &l.books[&A];
        assert_eq!(a.held, (2, 0, 2));
        assert_eq!((a.paid, a.back), (9, 0));
    }

    #[test]
    fn the_market_keeps_its_last_trades_and_an_account_its_own() {
        let mut l = Ledger::default();
        let s = state(1);
        for _ in 0..RECENT + 5 {
            l.observe(&[traded(Some(A), Side::Buy, true, SET, 1, 0)], s);
        }
        assert_eq!(l.recent.len(), RECENT);
        assert_eq!(l.books[&A].last.len(), OWN);
        assert_eq!(l.books[&A].trades as usize, RECENT + 5);
    }
}
