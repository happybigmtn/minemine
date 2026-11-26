//! ODDS v1 central limit order book with atomic chain-state resolution
//! (`docs/research/grok-23nov/02-prediction-market-cold-start.md`, `docs/build/ODDS-GENESIS-SLATE.md`).
//!
//! Design guarantees:
//! - **Central limit order book (not an AMM):** binary Yes/No shares priced in basis points
//!   (`1..=9_999`, where `10_000` = 1.00 MINE payout per winning share). Supports direct secondary
//!   matching (`Buy Yes` vs `Sell Yes`), complementary mint matching (`Buy Yes @ p` vs `Buy No @ q`
//!   when `p + q >= 10_000`), and complementary merge matching (`Sell Yes @ p` vs `Sell No @ q`
//!   when `p + q <= 10_000`) in deterministic price-time priority.
//! - **Curated house markets only:** opened via `ChainInput::OddsOpenMarket` (no oracle, no
//!   user-created markets). Each listing requires an active protocol vault cap (`QuotedMarket::Odds`)
//!   and seeds initial two-sided vault quotes from `RuleAccount::Liquidity`.
//! - **Atomic chain-state resolution:** resolved directly inside the settling transaction of the
//!   observed RAKE house round (`house.rs`), RAKE/MYTH table (`tables.rs`), MYTH business match
//!   (`biz.rs`), or dated on-chain season checkpoint (`State::odds_seasons`). Any market that passes
//!   `resolve_by_height` without an eligible outcome resolves as `Void`, splitting collateral 50/50.
//! - **D-495 zero-burn fee split:** taker fees route through `fee_split::route_fee` (vault share,
//!   depth maker rebate cap `<= 90%`, and 50/50 ODDS/MINE stakers, zero burn).

use core::cmp::Ordering;

use crate::effect::{Effect, Refusal};
use crate::fee_split::{self, FeeProduct};
use crate::num::{add, checked_mul_div, cmp_products, part, sub, Amount};
use crate::quoting_vault::{self, QuotedMarket};
use crate::state::State;
use crate::types::{AccountId, BusinessId, GameId, ProductId, TableId};

/// Price denominator for binary ODDS contracts (`10_000` bps = 1.00 MINE per share).
pub const ODDS_PRICE_SCALE: u32 = 10_000;

/// Maximum taker fee permitted on an ODDS v1 market: 5% (`500` bps).
pub const MAX_ODDS_FEE_BPS: u32 = 500;

/// Default initial vault bid price for both Yes and No on market open (`4_800` bps = 48¢, 4¢ spread).
pub const DEFAULT_VAULT_QUOTE_BPS: u32 = 4_800;

/// Binary outcome share side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OddsOutcome {
    /// Event occurred.
    Yes,
    /// Event did not occur.
    No,
}

impl OddsOutcome {
    /// Complementary binary outcome.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Yes => Self::No,
            Self::No => Self::Yes,
        }
    }
}

/// Limit order direction on an outcome share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OddsSide {
    /// Post MINE to acquire shares.
    Buy,
    /// Post shares to receive MINE.
    Sell,
}

/// Final immutable resolution of an ODDS v1 market.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OddsResolution {
    /// `Yes` shares redeem 1:1 for MINE; `No` shares redeem 0.
    Yes,
    /// `No` shares redeem 1:1 for MINE; `Yes` shares redeem 0.
    No,
    /// Voided / deadline expired: each share redeems 0.5 MINE (exact pair split).
    Void,
}

impl OddsResolution {
    /// Exact MINE payout for `(yes_shares, no_shares)` under this resolution.
    #[must_use]
    pub const fn payout(self, yes_shares: Amount, no_shares: Amount) -> Amount {
        match self {
            Self::Yes => yes_shares,
            Self::No => no_shares,
            Self::Void => yes_shares / 2 + no_shares / 2 + (yes_shares % 2 + no_shares % 2) / 2,
        }
    }
}

/// Predicate evaluated on a native RAKE / EDGE house book settlement (`house.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HousePredicate {
    /// Seat finishes ahead (`returned > stake`).
    FinishesAhead,
    /// Seat returns strictly less than half its stake (`2 * returned < stake`).
    UnderHalfStake,
}

/// Native on-chain state source that resolves an ODDS v1 market without any external oracle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OddsSource {
    /// Resolves atomically inside `house::settle` / `house::give_back` for `round`.
    HouseRound {
        /// Observed house book id (`0` binds to the first settling book of `game` if unbound, or
        /// exact `round` when nonzero).
        round: u64,
        /// Native house game (`Blackjack`, `Craps`, `Dragon Tiger`, `Roulette`, `Span`).
        game: GameId,
        /// Predicate evaluated on `(stake, returned)`.
        predicate: HousePredicate,
        /// Accounts barred from trading due to self-dealing control.
        excluded: Vec<AccountId>,
    },
    /// Resolves atomically inside `tables::settle` / `tables::settle_pot` / `tables::return_table`.
    TableMatch {
        /// Observed table id.
        table: TableId,
        /// Seat index whose win resolves `Yes`.
        seat_index: u8,
        /// Accounts barred from trading due to self-dealing control.
        excluded: Vec<AccountId>,
    },
    /// Resolves atomically inside `biz::settle` / `biz::give_back` for a MYTH or RAKE fixture.
    BizMatch {
        /// Business pool id (`MYTH`, `RAKE`, etc.).
        business: BusinessId,
        /// Product id within the business pool.
        product: ProductId,
        /// Match id within the product.
        match_id: u64,
        /// Seat account whose profitable settlement resolves `Yes`.
        seat_account: AccountId,
        /// Accounts barred from trading due to self-dealing control.
        excluded: Vec<AccountId>,
    },
    /// Resolves automatically at `checkpoint_height` from `State::odds_seasons[season_id]`.
    SeasonCheckpoint {
        /// Dated season identifier.
        season_id: u32,
        /// Block height at which standings are evaluated (`team_a_score > team_b_score` -> `Yes`;
        /// tie or trailing -> `No`; missing season -> `Void`).
        checkpoint_height: u64,
        /// Whether this is the final season market (requires `finalized == true` or resolves on
        /// current standings at `checkpoint_height`).
        is_final: bool,
    },
}

impl OddsSource {
    /// Returns `true` if `who` is barred from trading this market to prevent self-dealing.
    #[must_use]
    pub fn is_excluded(&self, who: &AccountId) -> bool {
        match self {
            Self::HouseRound { excluded, .. } | Self::TableMatch { excluded, .. } => {
                excluded.contains(who)
            }
            Self::BizMatch {
                seat_account,
                excluded,
                ..
            } => *seat_account == *who || excluded.contains(who),
            Self::SeasonCheckpoint { .. } => false,
        }
    }
}

/// Owner of a resting ODDS v1 order book entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OddsOrderOwner {
    /// External trader or market maker.
    Account(AccountId),
    /// Shared protocol quoting vault (`RuleAccount::Liquidity`).
    Vault,
}

/// One curated ODDS v1 binary order-book market (`State::odds_markets`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OddsMarket {
    /// Unique market id (1..=20 for the genesis slate).
    pub id: u32,
    /// Native chain-state resolution source (zero external oracles).
    pub source: OddsSource,
    /// Block height at which the market opened.
    pub opened_height: u64,
    /// Last block height accepting new orders, inclusive.
    pub trade_until_height: u64,
    /// Hard resolution deadline; unresolved markets void automatically at this height.
    pub resolve_by_height: u64,
    /// Taker fee in basis points (`<= MAX_ODDS_FEE_BPS`), routed via D-495 `fee_split`.
    pub taker_fee_bps: u32,
    /// Isolated MINE collateral escrow backing all minted open shares.
    /// Counted in `invariants::total_mine`.
    pub collateral_escrow: Amount,
    /// Total outstanding Yes (== No) share pairs prior to claims.
    pub open_interest: Amount,
    /// Cumulative cash volume in MINE traded on this book.
    pub volume_mine: Amount,
    /// Monotonic order id counter for price-time priority.
    pub next_order_id: u64,
    /// Protocol vault's held Yes shares on this market.
    pub vault_yes: Amount,
    /// Protocol vault's held No shares on this market.
    pub vault_no: Amount,
    /// Protocol vault's net MINE cost basis deployed into this market.
    pub vault_cost_basis: Amount,
    /// Immutable terminal resolution (`None` while open).
    pub resolution: Option<OddsResolution>,
    /// Block height at which resolution occurred (`0` while open).
    pub resolved_height: u64,
}

/// One resting limit order on an ODDS v1 order book (`State::odds_orders`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OddsOrder {
    /// Unique order id within `market_id` (ascending time priority).
    pub id: u64,
    /// Market id.
    pub market_id: u32,
    /// Order owner (`Account` or `Vault`).
    pub owner: OddsOrderOwner,
    /// Buy or Sell.
    pub side: OddsSide,
    /// Yes or No outcome share.
    pub outcome: OddsOutcome,
    /// Limit price in basis points (`1..=9_999`).
    pub price_bps: u32,
    /// Remaining unfilled shares.
    pub remaining_shares: Amount,
    /// Remaining escrowed MINE (nonzero for `Buy` orders; `0` for `Sell` orders).
    /// Counted in `invariants::total_mine`.
    pub escrowed_mine: Amount,
    /// Block height when the order was placed.
    pub placed_height: u64,
}

/// One account's settled share position in an ODDS v1 market (`State::odds_positions`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OddsPosition {
    /// Owned Yes shares (not locked in resting Sell orders).
    pub yes_shares: Amount,
    /// Owned No shares (not locked in resting Sell orders).
    pub no_shares: Amount,
}

/// On-chain standings for a dated ODDS season (`State::odds_seasons`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OddsSeason {
    /// Team A cumulative score.
    pub team_a_score: u64,
    /// Team B cumulative score.
    pub team_b_score: u64,
    /// Last block height at which standings were updated.
    pub updated_height: u64,
    /// Whether the season has reached final standings.
    pub finalized: bool,
}

fn ceil_mul_div(a: Amount, b: Amount, d: Amount) -> Option<Amount> {
    let floor = checked_mul_div(a, b, d)?;
    if cmp_products(floor, d, a, b) == Ordering::Less {
        floor.checked_add(1)
    } else {
        Some(floor)
    }
}

/// Exact MINE required to buy `shares` at `price_bps`, rounded up.
#[must_use]
pub fn buy_cost(shares: Amount, price_bps: u32) -> Option<Amount> {
    ceil_mul_div(
        shares,
        Amount::from(price_bps),
        Amount::from(ODDS_PRICE_SCALE),
    )
}

/// Exact MINE paid to sell `shares` at `price_bps`, rounded down.
#[must_use]
pub fn sell_proceeds(shares: Amount, price_bps: u32) -> Amount {
    checked_mul_div(
        shares,
        Amount::from(price_bps),
        Amount::from(ODDS_PRICE_SCALE),
    )
    .unwrap_or(0)
}

/// Returns the current Yes midpoint in basis points for `market_id` (`5_000` if empty).
#[must_use]
pub fn midpoint_bps(s: &State, market_id: u32) -> u32 {
    let mut best_bid: Option<u32> = None;
    let mut best_ask: Option<u32> = None;
    for ((m_id, _), order) in &s.odds_orders {
        if *m_id != market_id || order.remaining_shares == 0 {
            continue;
        }
        match (order.side, order.outcome) {
            (OddsSide::Buy, OddsOutcome::Yes) => {
                best_bid = Some(best_bid.map_or(order.price_bps, |b| b.max(order.price_bps)));
            }
            (OddsSide::Sell, OddsOutcome::No) => {
                let p = ODDS_PRICE_SCALE.saturating_sub(order.price_bps);
                best_bid = Some(best_bid.map_or(p, |b| b.max(p)));
            }
            (OddsSide::Buy, OddsOutcome::No) => {
                let p = ODDS_PRICE_SCALE.saturating_sub(order.price_bps);
                best_ask = Some(best_ask.map_or(p, |a| a.min(p)));
            }
            (OddsSide::Sell, OddsOutcome::Yes) => {
                best_ask = Some(best_ask.map_or(order.price_bps, |a| a.min(order.price_bps)));
            }
        }
    }
    match (best_bid, best_ask) {
        (Some(b), Some(a)) => (b + a) / 2,
        (Some(b), None) => b,
        (None, Some(a)) => a,
        (None, None) => ODDS_PRICE_SCALE / 2,
    }
}

fn credit_shares(
    s: &mut State,
    market_id: u32,
    owner: OddsOrderOwner,
    outcome: OddsOutcome,
    shares: Amount,
) {
    if shares == 0 {
        return;
    }
    match owner {
        OddsOrderOwner::Account(who) => {
            let mut pos = s
                .odds_positions
                .get(&(market_id, who))
                .copied()
                .unwrap_or_default();
            match outcome {
                OddsOutcome::Yes => pos.yes_shares = add(pos.yes_shares, shares),
                OddsOutcome::No => pos.no_shares = add(pos.no_shares, shares),
            }
            s.odds_positions.insert((market_id, who), pos);
        }
        OddsOrderOwner::Vault => {
            if let Some(m) = s.odds_markets.get_mut(&market_id) {
                match outcome {
                    OddsOutcome::Yes => m.vault_yes = add(m.vault_yes, shares),
                    OddsOutcome::No => m.vault_no = add(m.vault_no, shares),
                }
            }
        }
    }
}

fn debit_shares(
    s: &mut State,
    market_id: u32,
    who: AccountId,
    outcome: OddsOutcome,
    shares: Amount,
) -> Result<(), Refusal> {
    let mut pos = s
        .odds_positions
        .get(&(market_id, who))
        .copied()
        .ok_or(Refusal::Insufficient)?;
    match outcome {
        OddsOutcome::Yes => {
            if pos.yes_shares < shares {
                return Err(Refusal::Insufficient);
            }
            pos.yes_shares -= shares;
        }
        OddsOutcome::No => {
            if pos.no_shares < shares {
                return Err(Refusal::Insufficient);
            }
            pos.no_shares -= shares;
        }
    }
    if pos.yes_shares == 0 && pos.no_shares == 0 {
        s.odds_positions.remove(&(market_id, who));
    } else {
        s.odds_positions.insert((market_id, who), pos);
    }
    Ok(())
}

/// Opens a curated ODDS v1 house market (`ChainInput::OddsOpenMarket`).
///
/// Enforces the protocol vault listing gate: `QuotedMarket::Odds(id)` must be registered and active
/// and the vault must fund `vault_seed_mine` (within its per-market cap) to post immediate
/// two-sided resting quotes on the CLOB.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_market(
    s: &mut State,
    id: u32,
    source: OddsSource,
    trade_until_height: u64,
    resolve_by_height: u64,
    taker_fee_bps: u32,
    vault_seed_mine: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.params.odds_active {
        return Err(Refusal::OddsClosed);
    }
    if id == 0
        || s.odds_markets.contains_key(&id)
        || taker_fee_bps > MAX_ODDS_FEE_BPS
        || trade_until_height < s.height
        || resolve_by_height < trade_until_height
        || vault_seed_mine < 2
    {
        return Err(Refusal::BadParam);
    }
    // Protocol vault listing gate: a market the vault cannot quote is not listed.
    let quoted = QuotedMarket::Odds(id);
    quoting_vault::deploy_mine(s, quoted, vault_seed_mine)?;

    let half_seed = vault_seed_mine / 2;
    let other_half = sub(vault_seed_mine, half_seed);
    let yes_shares = checked_mul_div(
        half_seed,
        Amount::from(ODDS_PRICE_SCALE),
        Amount::from(DEFAULT_VAULT_QUOTE_BPS),
    )
    .unwrap_or(0);
    let no_shares = checked_mul_div(
        other_half,
        Amount::from(ODDS_PRICE_SCALE),
        Amount::from(DEFAULT_VAULT_QUOTE_BPS),
    )
    .unwrap_or(0);
    if yes_shares == 0 || no_shares == 0 {
        // Undo deployment cleanly.
        quoting_vault::settle_market_return(s, quoted, vault_seed_mine, vault_seed_mine);
        return Err(Refusal::BadParam);
    }

    let market = OddsMarket {
        id,
        source,
        opened_height: s.height,
        trade_until_height,
        resolve_by_height,
        taker_fee_bps,
        collateral_escrow: 0,
        open_interest: 0,
        volume_mine: 0,
        next_order_id: 3,
        vault_yes: 0,
        vault_no: 0,
        vault_cost_basis: vault_seed_mine,
        resolution: None,
        resolved_height: 0,
    };
    s.odds_markets.insert(id, market);

    // Seed resting two-sided protocol vault quotes (Buy Yes @ 48% and Buy No @ 48%).
    s.odds_orders.insert(
        (id, 1),
        OddsOrder {
            id: 1,
            market_id: id,
            owner: OddsOrderOwner::Vault,
            side: OddsSide::Buy,
            outcome: OddsOutcome::Yes,
            price_bps: DEFAULT_VAULT_QUOTE_BPS,
            remaining_shares: yes_shares,
            escrowed_mine: half_seed,
            placed_height: s.height,
        },
    );
    s.odds_orders.insert(
        (id, 2),
        OddsOrder {
            id: 2,
            market_id: id,
            owner: OddsOrderOwner::Vault,
            side: OddsSide::Buy,
            outcome: OddsOutcome::No,
            price_bps: DEFAULT_VAULT_QUOTE_BPS,
            remaining_shares: no_shares,
            escrowed_mine: other_half,
            placed_height: s.height,
        },
    );
    fx.push(Effect::OddsMarketOpened {
        market_id: id,
        trade_until_height,
        resolve_by_height,
        vault_seed_mine,
    });
    Ok(())
}

/// Updates dated season standings on chain (`ChainInput::OddsUpdateSeason`).
pub(crate) fn update_season(
    s: &mut State,
    season_id: u32,
    team_a_score: u64,
    team_b_score: u64,
    finalized: bool,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if season_id == 0 {
        return Err(Refusal::BadParam);
    }
    if let Some(existing) = s.odds_seasons.get(&season_id) {
        if existing.finalized {
            return Err(Refusal::OddsClosed);
        }
    }
    s.odds_seasons.insert(
        season_id,
        OddsSeason {
            team_a_score,
            team_b_score,
            updated_height: s.height,
            finalized,
        },
    );
    fx.push(Effect::OddsSeasonUpdated {
        season_id,
        team_a_score,
        team_b_score,
        finalized,
    });
    Ok(())
}

/// Places a limit order on an ODDS v1 binary order book (`TxBody::OddsPlaceOrder`).
///
/// Crosses immediately against best-priced opposing orders (direct secondary or complementary
/// mint/merge) in deterministic price-time priority, then rests any remaining shares on the book.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_order(
    s: &mut State,
    who: AccountId,
    market_id: u32,
    side: OddsSide,
    outcome: OddsOutcome,
    price_bps: u32,
    shares: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if shares == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if price_bps == 0 || price_bps >= ODDS_PRICE_SCALE {
        return Err(Refusal::BadParam);
    }
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let market = s.odds_markets.get(&market_id).ok_or(Refusal::OddsClosed)?.clone();
    if market.resolution.is_some() || s.height > market.trade_until_height {
        return Err(Refusal::OddsClosed);
    }
    if market.source.is_excluded(&who) {
        return Err(Refusal::NotAllowed);
    }
    // Also enforce live self-dealing check if observing an open house round.
    if let OddsSource::HouseRound { round, .. } = &market.source {
        if *round > 0 {
            if let Some(hr) = s.house_rounds.get(round) {
                if hr.account == who {
                    return Err(Refusal::NotAllowed);
                }
            }
        }
    }
    if let OddsSource::TableMatch { table, .. } = &market.source {
        if let Some(tbl) = s.tables.get(table) {
            if tbl.seats.iter().any(|seat| {
                matches!(seat.payee, crate::types::Payee::Account(a) if a == who)
            }) {
                return Err(Refusal::NotAllowed);
            }
        }
    }

    let liq_backing = s
        .params
        .spot_liquidity_mine
        .max(s.rule_balance(crate::types::RuleAccount::Liquidity));
    let oi_cap = if s.params.odds_oi_cap_bps_of_liquidity > 0 {
        part(liq_backing, s.params.odds_oi_cap_bps_of_liquidity as u32)
    } else {
        Amount::MAX
    };
    let max_vault_payout = if s.params.odds_max_payout_bps_of_liquidity > 0 {
        part(
            liq_backing,
            s.params.odds_max_payout_bps_of_liquidity as u32,
        )
    } else {
        Amount::MAX
    };
    if side == OddsSide::Buy && market.open_interest >= oi_cap {
        return Err(Refusal::OddsClosed);
    }

    // Lock worst-case collateral up front (atomically refunded for price improvement / unused fee).
    let mut taker_mine_budget: Amount = 0;
    match side {
        OddsSide::Buy => {
            let max_cost = buy_cost(shares, price_bps).ok_or(Refusal::BadParam)?;
            let max_fee = part(max_cost, market.taker_fee_bps);
            let total_lock = max_cost.checked_add(max_fee).ok_or(Refusal::BadParam)?;
            s.debit(who, total_lock)?;
            taker_mine_budget = total_lock;
        }
        OddsSide::Sell => {
            debit_shares(s, market_id, who, outcome, shares)?;
        }
    }

    // Collect crossing candidates sorted by best execution price for taker, then ascending order id.
    let mut candidates: Vec<(u32, u64, bool)> = Vec::new();
    for ((m_id, oid), ord) in &s.odds_orders {
        if *m_id != market_id || ord.remaining_shares == 0 {
            continue;
        }
        if matches!(ord.owner, OddsOrderOwner::Account(owner) if owner == who) {
            continue;
        }
        match side {
            OddsSide::Buy => {
                if ord.side == OddsSide::Sell && ord.outcome == outcome && ord.price_bps <= price_bps {
                    candidates.push((ord.price_bps, *oid, false));
                } else if ord.side == OddsSide::Buy
                    && ord.outcome == outcome.opposite()
                    && price_bps + ord.price_bps >= ODDS_PRICE_SCALE
                {
                    let eff_price = ODDS_PRICE_SCALE - ord.price_bps;
                    candidates.push((eff_price, *oid, true));
                }
            }
            OddsSide::Sell => {
                if ord.side == OddsSide::Buy && ord.outcome == outcome && ord.price_bps >= price_bps {
                    candidates.push((ord.price_bps, *oid, false));
                } else if ord.side == OddsSide::Sell
                    && ord.outcome == outcome.opposite()
                    && price_bps + ord.price_bps <= ODDS_PRICE_SCALE
                {
                    let eff_price = ODDS_PRICE_SCALE - ord.price_bps;
                    candidates.push((eff_price, *oid, true));
                }
            }
        }
    }
    match side {
        OddsSide::Buy => candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))),
        OddsSide::Sell => candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1))),
    }

    let mut remaining = shares;
    let mut filled_total: Amount = 0;
    let mut total_fees: Amount = 0;
    let mut vault_touched = false;
    let mut cap_blocked = false;

    for (exec_price_bps, oid, complementary) in candidates {
        if remaining == 0 {
            break;
        }
        let Some(mut resting) = s.odds_orders.get(&(market_id, oid)).copied() else {
            continue;
        };
        let mut fill_shares = remaining.min(resting.remaining_shares);
        if fill_shares == 0 {
            continue;
        }

        match (side, complementary) {
            // Buy taker vs Buy opposite maker -> mint complementary pair backed 1:1 by MINE escrow.
            (OddsSide::Buy, true) => {
                if let Some(m) = s.odds_markets.get(&market_id) {
                    let oi_room = oi_cap.saturating_sub(m.open_interest);
                    let vault_room = if resting.owner == OddsOrderOwner::Vault {
                        let cur_side = match outcome.opposite() {
                            OddsOutcome::Yes => m.vault_yes,
                            OddsOutcome::No => m.vault_no,
                        };
                        max_vault_payout.saturating_sub(cur_side)
                    } else {
                        Amount::MAX
                    };
                    fill_shares = fill_shares.min(oi_room).min(vault_room);
                    if fill_shares == 0 {
                        cap_blocked = true;
                        continue;
                    }
                    if resting.owner == OddsOrderOwner::Vault {
                        vault_touched = true;
                    }
                }
                let raw_maker_part = if fill_shares == resting.remaining_shares {
                    resting.escrowed_mine
                } else {
                    checked_mul_div(resting.escrowed_mine, fill_shares, resting.remaining_shares)
                        .unwrap_or(0)
                };
                let maker_part = raw_maker_part.min(fill_shares);
                // Total collateral minted is `fill_shares` MINE; taker supplies `fill_shares - maker_part`.
                let taker_part = sub(fill_shares, maker_part);
                let fee = part(taker_part, market.taker_fee_bps);
                let need = add(taker_part, fee);
                if need > taker_mine_budget {
                    break;
                }
                taker_mine_budget = sub(taker_mine_budget, need);
                resting.escrowed_mine = sub(resting.escrowed_mine, maker_part);
                resting.remaining_shares = sub(resting.remaining_shares, fill_shares);

                if let Some(m) = s.odds_markets.get_mut(&market_id) {
                    m.collateral_escrow = add(m.collateral_escrow, add(taker_part, maker_part));
                    m.open_interest = add(m.open_interest, fill_shares);
                    m.volume_mine = add(m.volume_mine, taker_part);
                }
                credit_shares(s, market_id, OddsOrderOwner::Account(who), outcome, fill_shares);
                credit_shares(s, market_id, resting.owner, outcome.opposite(), fill_shares);
                if let OddsOrderOwner::Account(maker_acct) = resting.owner {
                    quoting_vault::record_maker_fill(s, maker_acct, maker_part);
                }
                fee_split::route_fee(
                    s,
                    FeeProduct::Odds,
                    Some(QuotedMarket::Odds(market_id)),
                    fee,
                    true,
                    fx,
                );
                total_fees = add(total_fees, fee);
            }
            // Buy taker vs Sell same-outcome maker -> direct secondary transfer.
            (OddsSide::Buy, false) => {
                let Some(notional) = buy_cost(fill_shares, exec_price_bps) else {
                    break;
                };
                let fee = part(notional, market.taker_fee_bps);
                let need = add(notional, fee);
                if need > taker_mine_budget {
                    break;
                }
                taker_mine_budget = sub(taker_mine_budget, need);
                resting.remaining_shares = sub(resting.remaining_shares, fill_shares);
                if let Some(m) = s.odds_markets.get_mut(&market_id) {
                    m.volume_mine = add(m.volume_mine, notional);
                }
                credit_shares(s, market_id, OddsOrderOwner::Account(who), outcome, fill_shares);
                match resting.owner {
                    OddsOrderOwner::Account(maker_acct) => {
                        s.credit(maker_acct, notional);
                        quoting_vault::record_maker_fill(s, maker_acct, notional);
                    }
                    OddsOrderOwner::Vault => {
                        s.rule_add(crate::types::RuleAccount::Liquidity, notional);
                    }
                }
                fee_split::route_fee(
                    s,
                    FeeProduct::Odds,
                    Some(QuotedMarket::Odds(market_id)),
                    fee,
                    true,
                    fx,
                );
                total_fees = add(total_fees, fee);
            }
            // Sell taker vs Buy same-outcome maker -> direct secondary transfer.
            (OddsSide::Sell, false) => {
                let notional = if fill_shares == resting.remaining_shares {
                    resting.escrowed_mine
                } else {
                    checked_mul_div(resting.escrowed_mine, fill_shares, resting.remaining_shares)
                        .unwrap_or(0)
                };
                let fee = part(notional, market.taker_fee_bps);
                let net_to_taker = sub(notional, fee);
                resting.escrowed_mine = sub(resting.escrowed_mine, notional);
                resting.remaining_shares = sub(resting.remaining_shares, fill_shares);
                if let Some(m) = s.odds_markets.get_mut(&market_id) {
                    m.volume_mine = add(m.volume_mine, notional);
                }
                credit_shares(s, market_id, resting.owner, outcome, fill_shares);
                if let OddsOrderOwner::Account(maker_acct) = resting.owner {
                    quoting_vault::record_maker_fill(s, maker_acct, notional);
                }
                s.credit(who, net_to_taker);
                fee_split::route_fee(
                    s,
                    FeeProduct::Odds,
                    Some(QuotedMarket::Odds(market_id)),
                    fee,
                    true,
                    fx,
                );
                total_fees = add(total_fees, fee);
            }
            // Sell taker vs Sell opposite maker -> burn complementary pair, release `fill_shares` MINE.
            (OddsSide::Sell, true) => {
                let maker_gross = sell_proceeds(fill_shares, resting.price_bps);
                let taker_gross = sub(fill_shares, maker_gross);
                let fee = part(taker_gross, market.taker_fee_bps);
                let net_to_taker = sub(taker_gross, fee);
                resting.remaining_shares = sub(resting.remaining_shares, fill_shares);
                if let Some(m) = s.odds_markets.get_mut(&market_id) {
                    m.collateral_escrow = sub(m.collateral_escrow, fill_shares);
                    m.open_interest = sub(m.open_interest, fill_shares);
                    m.volume_mine = add(m.volume_mine, taker_gross);
                }
                match resting.owner {
                    OddsOrderOwner::Account(maker_acct) => {
                        s.credit(maker_acct, maker_gross);
                        quoting_vault::record_maker_fill(s, maker_acct, maker_gross);
                    }
                    OddsOrderOwner::Vault => {
                        s.rule_add(crate::types::RuleAccount::Liquidity, maker_gross);
                    }
                }
                s.credit(who, net_to_taker);
                fee_split::route_fee(
                    s,
                    FeeProduct::Odds,
                    Some(QuotedMarket::Odds(market_id)),
                    fee,
                    true,
                    fx,
                );
                total_fees = add(total_fees, fee);
            }
        }

        if resting.remaining_shares == 0 {
            if resting.escrowed_mine > 0 {
                match resting.owner {
                    OddsOrderOwner::Account(maker_acct) => s.credit(maker_acct, resting.escrowed_mine),
                    OddsOrderOwner::Vault => {
                        s.rule_add(crate::types::RuleAccount::Liquidity, resting.escrowed_mine);
                    }
                }
            }
            s.odds_orders.remove(&(market_id, oid));
        } else {
            s.odds_orders.insert((market_id, oid), resting);
        }
        remaining = sub(remaining, fill_shares);
        filled_total = add(filled_total, fill_shares);
    }

    if filled_total == 0 && cap_blocked {
        if taker_mine_budget > 0 {
            s.credit(who, taker_mine_budget);
        }
        return Err(Refusal::OddsClosed);
    }

    // Rest any unfilled shares on the book and refund excess locked MINE.
    let mut rested_id: u64 = 0;
    if remaining > 0 {
        let oid = {
            let m = s.odds_markets.get_mut(&market_id).expect("market exists");
            let id = m.next_order_id;
            m.next_order_id = id.saturating_add(1);
            id
        };
        let rest_escrow = match side {
            OddsSide::Buy => {
                let need = buy_cost(remaining, price_bps).unwrap_or(taker_mine_budget);
                let lock = need.min(taker_mine_budget);
                taker_mine_budget = sub(taker_mine_budget, lock);
                lock
            }
            OddsSide::Sell => 0,
        };
        s.odds_orders.insert(
            (market_id, oid),
            OddsOrder {
                id: oid,
                market_id,
                owner: OddsOrderOwner::Account(who),
                side,
                outcome,
                price_bps,
                remaining_shares: remaining,
                escrowed_mine: rest_escrow,
                placed_height: s.height,
            },
        );
        rested_id = oid;
    }

    if taker_mine_budget > 0 {
        s.credit(who, taker_mine_budget);
    }
    if vault_touched {
        rebalance_vault_quotes(s, market_id);
    }

    fx.push(Effect::OddsOrderPlaced {
        market_id,
        account: who,
        order_id: rested_id,
        side,
        outcome,
        price_bps,
        filled_shares: filled_total,
        resting_shares: remaining,
        fees: total_fees,
    });
    Ok(())
}

/// Computes an inventory-skewed resting vault quote price (`bps` inside `1..ODDS_PRICE_SCALE`)
/// to protect the vault against one-sided inventory drains (red-team Fix 2).
pub fn skewed_vault_price_bps(
    base_bps: u32,
    vault_yes: Amount,
    vault_no: Amount,
    skew_bps: u16,
    outcome: OddsOutcome,
) -> u32 {
    if skew_bps == 0 {
        return base_bps.clamp(1, ODDS_PRICE_SCALE - 1);
    }
    let total = add(vault_yes, vault_no);
    if total == 0 {
        return base_bps.clamp(1, ODDS_PRICE_SCALE - 1);
    }
    let delta = match outcome {
        OddsOutcome::Yes => i128::try_from(vault_no.min(Amount::from(u64::MAX))).unwrap_or(0)
            - i128::try_from(vault_yes.min(Amount::from(u64::MAX))).unwrap_or(0),
        OddsOutcome::No => i128::try_from(vault_yes.min(Amount::from(u64::MAX))).unwrap_or(0)
            - i128::try_from(vault_no.min(Amount::from(u64::MAX))).unwrap_or(0),
    };
    let shift = delta
        .saturating_mul(i128::from(skew_bps))
        / i128::try_from(total.min(Amount::from(u64::MAX))).unwrap_or(1).max(1);
    let adjusted = i64::from(base_bps).saturating_add(i64::try_from(shift).unwrap_or(0));
    u32::try_from(adjusted.clamp(1, i64::from(ODDS_PRICE_SCALE - 1))).unwrap_or(base_bps)
}

/// Refreshes resting vault orders in `market_id` using `skewed_vault_price_bps` while keeping
/// `escrowed_mine` constant so total MINE conservation is invariant.
fn rebalance_vault_quotes(s: &mut State, market_id: u32) {
    let skew_bps = s.params.odds_skew_bps;
    if skew_bps == 0 {
        return;
    }
    let Some((vault_yes, vault_no)) = s
        .odds_markets
        .get(&market_id)
        .map(|m| (m.vault_yes, m.vault_no))
    else {
        return;
    };
    let vault_ids: Vec<(u64, OddsOutcome, Amount)> = s
        .odds_orders
        .iter()
        .filter(|((mid, _), ord)| {
            *mid == market_id
                && ord.owner == OddsOrderOwner::Vault
                && ord.side == OddsSide::Buy
                && ord.escrowed_mine > 0
        })
        .map(|((_, oid), ord)| (*oid, ord.outcome, ord.escrowed_mine))
        .collect();
    for (oid, outcome, escrowed_mine) in vault_ids {
        let new_price = skewed_vault_price_bps(
            DEFAULT_VAULT_QUOTE_BPS,
            vault_yes,
            vault_no,
            skew_bps,
            outcome,
        );
        let new_shares = checked_mul_div(
            escrowed_mine,
            Amount::from(ODDS_PRICE_SCALE),
            Amount::from(new_price),
        )
        .unwrap_or(0);
        if new_shares == 0 {
            continue;
        }
        if let Some(ord) = s.odds_orders.get_mut(&(market_id, oid)) {
            ord.price_bps = new_price;
            ord.remaining_shares = new_shares;
        }
    }
}

/// Cancels a resting ODDS v1 limit order and refunds its escrowed MINE or shares
/// (`TxBody::OddsCancelOrder`).
pub(crate) fn cancel_order(
    s: &mut State,
    who: AccountId,
    market_id: u32,
    order_id: u64,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let order = s
        .odds_orders
        .get(&(market_id, order_id))
        .copied()
        .ok_or(Refusal::WaitingState)?;
    if order.owner != OddsOrderOwner::Account(who) {
        return Err(Refusal::NotAllowed);
    }
    s.odds_orders.remove(&(market_id, order_id));
    match order.side {
        OddsSide::Buy => {
            if order.escrowed_mine > 0 {
                s.credit(who, order.escrowed_mine);
            }
        }
        OddsSide::Sell => {
            credit_shares(
                s,
                market_id,
                OddsOrderOwner::Account(who),
                order.outcome,
                order.remaining_shares,
            );
        }
    }
    fx.push(Effect::OddsOrderCancelled {
        market_id,
        account: who,
        order_id,
    });
    Ok(())
}

/// Resolves `market_id` once and atomically cancels all resting orders and settles the protocol
/// vault's inventory back into `RuleAccount::Liquidity` with realized PnL accounting.
pub(crate) fn resolve_market(
    s: &mut State,
    market_id: u32,
    resolution: OddsResolution,
    fx: &mut Vec<Effect>,
) {
    let Some(mut market) = s.odds_markets.get(&market_id).cloned() else {
        return;
    };
    if market.resolution.is_some() {
        return;
    }

    // 1. Cancel every resting order on this market, returning locked MINE / shares.
    let order_ids: Vec<u64> = s
        .odds_orders
        .keys()
        .filter(|(m_id, _)| *m_id == market_id)
        .map(|(_, oid)| *oid)
        .collect();
    let mut vault_returned: Amount = 0;
    for oid in order_ids {
        if let Some(order) = s.odds_orders.remove(&(market_id, oid)) {
            match order.side {
                OddsSide::Buy => match order.owner {
                    OddsOrderOwner::Account(who) => {
                        if order.escrowed_mine > 0 {
                            s.credit(who, order.escrowed_mine);
                        }
                    }
                    OddsOrderOwner::Vault => {
                        vault_returned = add(vault_returned, order.escrowed_mine);
                    }
                },
                OddsSide::Sell => match order.owner {
                    OddsOrderOwner::Account(who) => {
                        credit_shares(
                            s,
                            market_id,
                            OddsOrderOwner::Account(who),
                            order.outcome,
                            order.remaining_shares,
                        );
                    }
                    OddsOrderOwner::Vault => match order.outcome {
                        OddsOutcome::Yes => {
                            market.vault_yes = add(market.vault_yes, order.remaining_shares);
                        }
                        OddsOutcome::No => {
                            market.vault_no = add(market.vault_no, order.remaining_shares);
                        }
                    },
                },
            }
        }
    }

    // 2. Settle the protocol vault's own winning/void shares immediately.
    let vault_share_payout = resolution
        .payout(market.vault_yes, market.vault_no)
        .min(market.collateral_escrow);
    market.collateral_escrow = sub(market.collateral_escrow, vault_share_payout);
    market.vault_yes = 0;
    market.vault_no = 0;
    vault_returned = add(vault_returned, vault_share_payout);

    let cost_basis = market.vault_cost_basis;
    market.vault_cost_basis = 0;
    market.resolution = Some(resolution);
    market.resolved_height = s.height;
    s.odds_markets.insert(market_id, market);

    quoting_vault::settle_market_return(
        s,
        QuotedMarket::Odds(market_id),
        cost_basis,
        vault_returned,
    );
    fx.push(Effect::OddsResolved {
        market_id,
        resolution,
        vault_payout: vault_returned,
    });
}

/// Redeems winning or void shares of a resolved ODDS v1 market (`TxBody::OddsClaim`).
pub(crate) fn claim(
    s: &mut State,
    who: AccountId,
    market_id: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let market = s.odds_markets.get(&market_id).ok_or(Refusal::OddsClosed)?;
    let Some(res) = market.resolution else {
        return Err(Refusal::OddsClosed);
    };
    let pos = s
        .odds_positions
        .remove(&(market_id, who))
        .ok_or(Refusal::Insufficient)?;
    let payout = res
        .payout(pos.yes_shares, pos.no_shares)
        .min(market.collateral_escrow);
    if let Some(m) = s.odds_markets.get_mut(&market_id) {
        m.collateral_escrow = sub(m.collateral_escrow, payout);
    }
    if payout > 0 {
        s.credit_winnings(who, payout);
    }
    fx.push(Effect::OddsClaimed {
        market_id,
        account: who,
        payout,
    });
    Ok(())
}

/// Atomic hook called inside `house::settle`: resolves every open ODDS market observing this RAKE
/// or EDGE house book in the exact settling transaction.
pub(crate) fn on_house_settled(
    s: &mut State,
    round: u64,
    game: GameId,
    stake: Amount,
    returned: Amount,
    fx: &mut Vec<Effect>,
) {
    let mut matches: Vec<(u32, OddsResolution)> = Vec::new();
    for (&id, m) in &s.odds_markets {
        if m.resolution.is_some() {
            continue;
        }
        if let OddsSource::HouseRound {
            round: target_round,
            game: target_game,
            predicate,
            ..
        } = &m.source
        {
            let matched = if *target_round > 0 {
                *target_round == round && *target_game == game
            } else {
                *target_game == game
            };
            if matched {
                let yes = match predicate {
                    HousePredicate::FinishesAhead => returned > stake,
                    HousePredicate::UnderHalfStake => returned.saturating_mul(2) < stake,
                };
                matches.push((id, if yes { OddsResolution::Yes } else { OddsResolution::No }));
            }
        }
    }
    for (id, res) in matches {
        resolve_market(s, id, res, fx);
    }
}

/// Atomic hook called inside `house::give_back`: voids any open ODDS market observing a refunded
/// house round in the exact refund transaction.
pub(crate) fn on_house_returned(s: &mut State, round: u64, fx: &mut Vec<Effect>) {
    let matches: Vec<u32> = s
        .odds_markets
        .iter()
        .filter(|(_, m)| {
            m.resolution.is_none()
                && matches!(m.source, OddsSource::HouseRound { round: r, .. } if r > 0 && r == round)
        })
        .map(|(&id, _)| id)
        .collect();
    for id in matches {
        resolve_market(s, id, OddsResolution::Void, fx);
    }
}

/// Atomic hook called inside `tables::settle` / `tables::settle_pot`: resolves ODDS markets
/// observing a RAKE or MYTH table match in the exact settling transaction.
pub(crate) fn on_table_settled(
    s: &mut State,
    table: TableId,
    split: &[Amount],
    fx: &mut Vec<Effect>,
) {
    let max_pay = split.iter().copied().max().unwrap_or(0);
    let mut matches: Vec<(u32, OddsResolution)> = Vec::new();
    for (&id, m) in &s.odds_markets {
        if m.resolution.is_some() {
            continue;
        }
        if let OddsSource::TableMatch {
            table: target_table,
            seat_index,
            ..
        } = &m.source
        {
            if *target_table == table {
                let seat_pay = split.get(*seat_index as usize).copied().unwrap_or(0);
                let unique_winner =
                    max_pay > 0 && seat_pay == max_pay && split.iter().filter(|&&p| p == max_pay).count() == 1;
                matches.push((
                    id,
                    if unique_winner {
                        OddsResolution::Yes
                    } else {
                        OddsResolution::No
                    },
                ));
            }
        }
    }
    for (id, res) in matches {
        resolve_market(s, id, res, fx);
    }
}

/// Atomic hook called inside `tables::return_table`: voids ODDS markets observing a returned table.
pub(crate) fn on_table_returned(s: &mut State, table: TableId, fx: &mut Vec<Effect>) {
    let matches: Vec<u32> = s
        .odds_markets
        .iter()
        .filter(|(_, m)| {
            m.resolution.is_none()
                && matches!(m.source, OddsSource::TableMatch { table: t, .. } if t == table)
        })
        .map(|(&id, _)| id)
        .collect();
    for id in matches {
        resolve_market(s, id, OddsResolution::Void, fx);
    }
}

/// Atomic hook called inside `biz::settle`: resolves ODDS markets observing a MYTH or RAKE
/// business-pool match in the exact settling transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn on_biz_settled(
    s: &mut State,
    business: BusinessId,
    product: ProductId,
    match_id: u64,
    account: AccountId,
    locked: Amount,
    returned: Amount,
    fx: &mut Vec<Effect>,
) {
    let mut matches: Vec<(u32, OddsResolution)> = Vec::new();
    for (&id, m) in &s.odds_markets {
        if m.resolution.is_some() {
            continue;
        }
        if let OddsSource::BizMatch {
            business: b,
            product: p,
            match_id: mid,
            seat_account,
            ..
        } = &m.source
        {
            if *b == business && *p == product && *mid == match_id && *seat_account == account {
                let yes = returned > locked;
                matches.push((id, if yes { OddsResolution::Yes } else { OddsResolution::No }));
            }
        }
    }
    for (id, res) in matches {
        resolve_market(s, id, res, fx);
    }
}

/// Atomic hook called inside `biz::give_back`: voids ODDS markets observing a refunded fixture.
pub(crate) fn on_biz_refunded(
    s: &mut State,
    business: BusinessId,
    product: ProductId,
    account: AccountId,
    fx: &mut Vec<Effect>,
) {
    let matches: Vec<u32> = s
        .odds_markets
        .iter()
        .filter(|(_, m)| {
            m.resolution.is_none()
                && matches!(
                    m.source,
                    OddsSource::BizMatch {
                        business: b,
                        product: p,
                        seat_account,
                        ..
                    } if b == business && p == product && seat_account == account
                )
        })
        .map(|(&id, _)| id)
        .collect();
    for id in matches {
        resolve_market(s, id, OddsResolution::Void, fx);
    }
}

/// Head-of-block clock for ODDS v1:
/// 1. Resolves dated `SeasonCheckpoint` markets whose `checkpoint_height` has arrived from
///    `State::odds_seasons` (tie pays `No`; missing season pays `Void`).
/// 2. Voids any unresolved market whose `resolve_by_height` has arrived.
pub(crate) fn clock(s: &mut State, fx: &mut Vec<Effect>) {
    let mut to_resolve: Vec<(u32, OddsResolution)> = Vec::new();
    for (&id, m) in &s.odds_markets {
        if m.resolution.is_some() {
            continue;
        }
        if let OddsSource::SeasonCheckpoint {
            season_id,
            checkpoint_height,
            ..
        } = m.source
        {
            if s.height >= checkpoint_height {
                let res = match s.odds_seasons.get(&season_id) {
                    Some(season) => {
                        if season.team_a_score > season.team_b_score {
                            OddsResolution::Yes
                        } else {
                            // Ties pay No per ODDS-GENESIS-SLATE.md.
                            OddsResolution::No
                        }
                    }
                    None => OddsResolution::Void,
                };
                to_resolve.push((id, res));
                continue;
            }
        }
        if s.height >= m.resolve_by_height {
            to_resolve.push((id, OddsResolution::Void));
        }
    }
    for (id, res) in to_resolve {
        resolve_market(s, id, res, fx);
    }
}
