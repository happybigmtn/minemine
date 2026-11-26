//! The kernel invariants of `GDD.md` section 10.7, as checks that run.
//!
//! [`check_state`] holds of every state the kernel can reach. [`check_block`] holds of every block:
//! it compares the state before with the state after, and reads the block's effects. Debug builds
//! run `check_block` inside `apply`; the property tests and the fuzz target run it in every build.
//!
//! Each [`Breach`] names the invariant it belongs to. The proofs in `chain/proofs` state the same
//! predicates, so a proof and a test cannot drift apart without one of them failing.

use std::collections::BTreeMap;

use crate::effect::{Effect, Refusal};
use crate::num::{add, cmp_products, mul_div, part, Amount};
use crate::state::{DayTally, State};
use crate::types::{AccountId, Asset, Payee, RuleAccount, TableId, TableKind};

/// An invariant that does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Breach {
    /// Invariant 1. MINE in existence is not what the mint rule issued less what was burned.
    Supply {
        /// MINE found in the state.
        held: Amount,
        /// The first block's 100 million, plus mined, plus the treasury's credit, less burned.
        issued: Amount,
    },
    /// Invariants 2 and 15. More was mined than the schedule allows, or the treasury's credit is
    /// not equal to what was mined.
    Schedule,
    /// Invariant 1, second half. MINE was made or destroyed by something other than mining, the
    /// treasury's credit and the rake's burn.
    Unruly,
    /// Invariant 12. Embers in existence are not the 200,000 less those destroyed, or one was made.
    Embers {
        /// Embers found in the state.
        held: Amount,
        /// Those of the first block less those destroyed.
        expected: Amount,
    },
    /// Invariant 4. An account that may hold no Embers holds some, or bound MINE is where it may not be.
    Balances(AccountId),
    /// Invariant 6. A held buy-in is not its tier's buy-in, or a table's pool is not its seats' buy-ins.
    Held,
    /// Invariant 7. A table did not pay exactly its pool less the rake, with the rake divided as settled.
    TablePayment(TableId),
    /// Invariant 5. A table changed or vanished without being paid or returned.
    Wall(TableId),
    /// Invariant 9. A session key holds more than its budget, or its count of open buy-ins is wrong.
    Session(AccountId),
    /// Invariant 11. A lock or a chosen term was shortened, or a stake left before its notice or its lock ended.
    Lock(AccountId),
    /// Invariant 11. A rule-bound or service key has a stake, or a stake holds nothing.
    Stake(AccountId),
    /// Invariant 11. A day paid out something other than what it took in, or the treasury's stake
    /// took more than its cap.
    DayPayment,
    /// Invariant 12. The day's Embers passed their budget, or the bank traded twice or over its size.
    EmberRule,
    /// Invariant 13. The pool's product fell, or a batch paid out more than the pool held.
    Pool,
    /// Invariant 12. The last batch paid more than the pool held, or left an Ember in existence.
    LastBatch,
    /// Standing instructions moved more than arrived (GDD 9.12).
    Instruction(AccountId),
    /// The block's batch was not empty at the end of the block, or the index of waiting swaps is wrong.
    Batch,
    /// Invariant 3. An account's provisional shares, what it has in play unchecked, or its count
    /// of hours not yet final is not what the hours not yet final hold.
    Provisional(AccountId),
    /// Invariant 16. The ladder moved other than down by one power of ten with its effect, or the
    /// opening buy-ins or grants changed.
    Ladder,
    /// The height did not rise by one, time went back, or a refused block changed the state.
    Clock,
    /// Session keys (`keys.rs`). An account has more than it may, one twice, itself, or a scope
    /// that does not exist; a nonce went back or began under the ring's floor; a ring was
    /// removed or its floor fell; or a project key has a session key.
    Keys(AccountId),
    /// An account's owners broke their rule (`owners.rs`).
    Owners(AccountId),
    /// The forward (GDD 9.5; `forward.rs`): which of its rules does not hold.
    Forward(&'static str),
    /// House mode (GDD decision 143; `house.rs`): which of its rules does not hold.
    House(&'static str),
    /// A business pool (docs/build/BUSINESS-POOL.md; `biz.rs`): which of C1–C10 does not hold.
    Biz(&'static str),
    /// A PERP product invariant (PERP-PRODUCT §5.5/§6.6): the market aggregates are not their
    /// position leaves', a position is missing its obligation or its index row (or the
    /// reverse), the exposure join does not hold, or an index row disagrees with its
    /// position.
    Perp(&'static str),
    /// The rule-bound market-maker rebalancing guard (`mm_guard.rs`, D-307): budget cap,
    /// inventory, or dual-side invariant broken.
    MmGuard(&'static str),
    /// Curated ART vertical (`docs/design/ART-VERTICAL.md` §4.2; `art.rs`): which of A1–A8 does not hold.
    Art(&'static str),
    /// Drop-token spot markets (docs/build/TRADE-SPOT-MARKETS.md; `spot.rs`): which of S1–S7 does not hold.
    Spot(&'static str),
    /// Multi-asset external balances, bridge supply accounting, or loss-claim bounds (D-505).
    Assets(&'static str),
    /// Unified vote-escrow staking (`staking.rs`, D-495): conservation, lock monotonicity, or zero-burn breach.
    VeStaking(&'static str),
    /// 4-Phase Drop Graduation state machine (`graduation.rs`): escrow, commit, or clearing breach.
    Graduation(&'static str),
}

/// All MINE the state holds, wherever it is.
pub fn total_mine(s: &State) -> Amount {
    let mut total: Amount = 0;
    for account in s.accounts.values() {
        // Unchecked MINE (`fresh`) is part of `mine`, not beside it.
        total = add(total, add(account.mine, account.bound));
    }
    for balance in s.rule {
        total = add(total, balance);
    }
    for hold in s.holds.values() {
        total = add(total, hold.amount);
    }
    for table in s.tables.values() {
        total = add(total, table.pool);
    }
    for session in s.sessions.values() {
        total = add(total, session.escrow);
    }
    for stake in s.stakes.values() {
        total = add(total, add(stake.staked, stake.leaving));
    }
    for waiting in s.waiting.values() {
        if waiting.sell == Asset::Mine {
            total = add(total, waiting.amount);
        }
    }
    for order in &s.batch {
        if order.sell == Asset::Mine && !matches!(order.owner, crate::state::OrderOwner::Waiting(_))
        {
            total = add(total, order.amount);
        }
    }
    // The forward: the open contract's pot, the maker's and the bank's MINE, what is set aside
    // for settled contracts, and the rewards not yet paid.
    let f = &s.forward;
    total = add(total, add(add(f.pot, f.maker), add(f.bank.mine, s.rewards)));
    for record in s.settled.values() {
        total = add(total, record.pot);
    }
    for ob in s.fwd_obligations.values() {
        total = add(total, ob.margin);
    }
    // House cash (+ side_bucket), every open book's locked stake, and what the index committed
    // to holders and they have not yet claimed.
    total = add(total, add(s.house.cash, s.house.side_bucket));
    total = add(
        total,
        s.house.committed - s.house.claimed.min(s.house.committed),
    );
    for round in s.house_rounds.values() {
        total = add(total, add(round.stake, round.feed));
    }
    // Every jackpot pool, its reserve included, and the Hearth.
    for pool in s.house_pools.values() {
        total = add(total, add(pool.balance, pool.reserve));
    }
    total = add(total, add(s.hearth.balance, s.hearth.left));
    // Every business pool's compartments, and the escrows that live in the obligation leaves
    // (docs/build/BUSINESS-POOL.md section 2.3). The queue's debt is a liability, not cash, and
    // stays out, as the house queue's does.
    for p in s.biz_pools.values() {
        total = add(total, add(p.backing, p.side_bucket));
        total = add(total, p.claims_unpaid);
        total = add(total, p.committed - p.claimed.min(p.committed));
        total = add(total, p.payables_unpaid);
    }
    for o in s.biz_obligations.values() {
        total = add(total, o.locked);
    }
    for market in s.meme_markets.values() {
        total = add(total, market.curve.mine_reserve);
        total = add(total, add(market.product_fees, market.mine_fees));
    }
    for o in &s.meme_batch {
        if o.side == crate::types::Side::Buy {
            total = add(total, o.amount);
        }
    }
    for auction in s.meme_auctions.values() {
        total = add(total, auction.high_bid);
    }
    for market in s.meme_tickers.values() {
        total = add(total, market.curve.mine_reserve);
        total = add(total, add(market.product_fees, market.mine_fees));
    }
    for o in &s.meme_ticker_batch {
        if o.side == crate::types::Side::Buy {
            total = add(total, o.amount);
        }
    }
    // Refundable storage deposits and validator MINE bonds (D-505).
    for dep in s.storage_deposits.values() {
        total = add(total, dep.deposit);
    }
    for bond in s.validator_bonds.values() {
        total = add(total, bond.mine_bond);
    }
    // Curated ART bonding-curve reserves and any in-block ART batch escrows (A5).
    for r in s.art_releases.values() {
        total = add(total, r.reserve);
    }
    for o in &s.art_mint_batch {
        total = add(total, o.max_cost);
    }
    for o in &s.art_buy_batch {
        total = add(total, o.max_price);
    }
    // Drop-token spot pools: AMM MINE reserves, LP reward reserves, resting MINE limits, and batch.
    for pool in s.spot_pools.values() {
        total = add(total, pool.mine_reserve);
        total = add(total, pool.lp_reward_reserve);
    }
    for lim in s.spot_limits.values() {
        if lim.side == crate::types::SpotSide::SellMine {
            total = add(total, lim.amount);
        }
    }
    for o in &s.spot_batch {
        if o.side == crate::types::SpotSide::SellMine
            && !matches!(o.owner, crate::spot::SpotOrderOwner::Limit(_))
        {
            total = add(total, o.amount);
        }
    }
    if let Some(mine_ve) = s.ve_pools.get(&crate::types::StakeToken::Mine) {
        total = add(total, mine_ve.total_locked);
    }
    for vp in s.ve_pools.values() {
        total = add(total, vp.pending_fees);
        total = add(total, vp.settled_fees - vp.claimed_fees.min(vp.settled_fees));
        total = add(total, vp.stream_reservoir);
    }
    // Shared protocol quoting vault: maker rebate escrow, HIP-2 SPOT ladder bid escrows, external
    // maker SPOT quote bid escrows, and ODDS v1 collateral & resting Buy order escrows.
    total = add(total, s.quoting_vault.maker_rebate_pool);
    for ladder in s.spot_ladders.values() {
        total = add(total, ladder.bid_mine_escrow);
    }
    for quote in s.spot_quotes.values() {
        total = add(total, quote.bid_mine);
    }
    for market in s.odds_markets.values() {
        total = add(total, market.collateral_escrow);
    }
    for order in s.odds_orders.values() {
        total = add(total, order.escrowed_mine);
    }
    total = add(total, crate::graduation::total_escrowed_mine(s));
    add(
        add(total, add(s.pool.mine, s.bank.mine)),
        add(s.revenue.mine_today, s.revenue.mine_closed),
    )
}

/// House mode's own invariants (GDD decision 144; `house.rs`; EDGE-1 section 12):
///
/// - house cash, all profit paid and all committed to holders are exactly the allocation and
///   every stake won (conservation);
/// - the queue's debt is its entries' owed, every entry is inside [head, tail) and owed
///   something, and while any is owed house cash is zero (nothing waits that cash could pay);
/// - open exposure is exactly the open books' maximum profit, in all and table by table, and a
///   shared round's is never below what its accepted books together can win on an outcome,
///   and its sums are its open books' until one of them settles (no book leaves it alone);
/// - holders never claim more than was committed;
/// - EDGE issued is the eligible supply and what is pending, and nothing is pending for a day
///   whose activation close has passed.
fn check_house(s: &State) -> Result<(), Breach> {
    let bank = &s.house;
    let bad = |what: &'static str| Err(Breach::House(what));
    let mut open: Amount = 0;
    let mut tables: BTreeMap<crate::types::GameId, Amount> = BTreeMap::new();
    let now = crate::house::hour_at(s.params.genesis_ms, s.params.house.hour_ms, s.time_ms);
    let mut shared_hour: Amount = 0;
    let mut table_hours: BTreeMap<crate::types::GameId, Amount> = BTreeMap::new();
    // Each open shared round's open books: how many, and what they staked.
    let mut books: BTreeMap<u64, (u32, Amount)> = BTreeMap::new();
    for (id, round) in &s.house_rounds {
        if *id >= bank.next_round {
            return bad("a book is numbered past the next");
        }
        if round.stake > round.most_stake {
            return bad("a book's stake grew past its most");
        }
        match round.shared {
            None => {
                open = add(open, round.max_profit);
                *tables.entry(round.game).or_insert(0) += round.max_profit;
            }
            Some(sid) => {
                let b = books.entry(sid).or_insert((0, 0));
                b.0 += 1;
                b.1 = add(b.1, round.stake);
            }
        }
    }
    for (sid, sh) in &s.house_shared {
        let Some((open_books, open_staked)) = books.remove(sid) else {
            return bad("a shared round's books are not its open books");
        };
        if open_books != sh.books || sh.books == 0 {
            return bad("a shared round's books are not its open books");
        }
        // No book of a shared round leaves it but by settling (CASINO-GRILL finding 10): its
        // sums are exactly its open books' until one settles, and no less than theirs after.
        if (sh.settled == 0 && sh.staked != open_staked) || sh.staked < open_staked {
            return bad("a shared round's sums count a book that left it");
        }
        if sh.returns.is_empty() || sh.exposure < sh.worst() {
            return bad("a shared round's exposure is below what its books can win");
        }
        if sh.hour > now || sh.hour_profit > sh.exposure {
            return bad("a shared round's hour charge is outside its exposure");
        }
        if sh.hour == now {
            shared_hour = add(shared_hour, sh.hour_profit);
            let table_hour = table_hours.entry(sh.game).or_insert(0);
            *table_hour = add(*table_hour, sh.hour_profit);
        }
        // Its books, open and settled, win at most its exposure on the one outcome they share,
        // net of what the settled ones lost.
        if sh.lost > add(sh.exposure, sh.won) {
            return bad("a shared round paid past its exposure");
        }
        open = add(open, sh.exposure);
        *tables.entry(sh.game).or_insert(0) += sh.exposure;
    }
    if !books.is_empty() {
        return bad("a book names a shared round that is not open");
    }
    crate::house::as_vault(bank)
        .check_invariants_papertrade(&crate::house::papertrade_state(bank), &s.house_queue, open)
        .map_err(Breach::House)?;
    if bank.status == crate::vault::VaultStatus::Retired && !s.house_rounds.is_empty() {
        return bad("a retired house still has open rounds");
    }
    if shared_hour > 0 && (bank.hour != now || bank.hour_profit < shared_hour) {
        return bad("the casino's hour charge omits open shared rounds");
    }
    for (game, amount) in table_hours {
        if amount > 0
            && s.house_tables
                .get(&game)
                .is_none_or(|table| table.hour != now || table.hour_profit < amount)
        {
            return bad("a table's hour charge omits open shared rounds");
        }
    }
    for (game, t) in &s.house_tables {
        if t.open != tables.get(game).copied().unwrap_or(0) {
            return bad("a table's exposure is not its open books'");
        }
    }
    if bank.claimed > bank.committed {
        return bad("holders claimed more than was committed");
    }
    let pending = s.house_pending.values().fold(0, |a: Amount, b| add(a, *b));
    let spot_edge = crate::spot::escrowed_tokens(s, crate::types::SpotAsset::Edge);
    let ve_edge = s
        .ve_pools
        .get(&crate::types::StakeToken::Edge)
        .map_or(0, |vp| vp.total_locked);
    let grad_edge =
        crate::graduation::escrowed_and_burned_tokens(s, crate::types::SpotAsset::Edge);
    if add(
        add(add(add(bank.supply, pending), spot_edge), ve_edge),
        grad_edge,
    ) != bank.issued
        || s.house_pending.keys().any(|day| *day < bank.activated_through_day)
    {
        return bad("EDGE issued is not the eligible supply, pending, spot custody, and ve custody");
    }
    check_pools(s)?;
    check_hearth(s)
}

/// The business pools' own invariants (docs/build/BUSINESS-POOL.md section 2.3; `biz.rs`):
/// the conservation identity C1–C10, checked for every pool of the state.
///
/// - C1: `backing + claims_unpaid + committed + payables_unpaid + paid` is exactly
///   `allocation + won + payables_in` — the ledger identity.
/// - C2: `escrow_open` is what the pool's open obligation leaves lock.
/// - C3: `claims_unpaid` is what its funded-claim leaves owe.
/// - C4: `payables_unpaid` is what its payable leaves owe.
/// - C5: `queue_debt` is its queue leaves' owed; every entry is in `[head, tail)` and owed
///   something.
/// - C6: while any is owed, `backing` is zero — free cash pays debt first.
/// - C7: `exposure_open` is the open obligations' worst case, in all and product by product.
/// - C8: `claimed` never passes `committed`.
/// - C9: `issued` is the eligible supply plus every pending bucket; each pending bucket is its
///   accounts' pending units of that period.
/// - C10: what holders may still take — every account's accrued, with the sub-scale fractions
///   and the carry — is exactly `committed − claimed`.
fn check_biz(s: &State) -> Result<(), Breach> {
    for (b, p) in &s.biz_pools {
        let bad = |what: &'static str| Err(Breach::Biz(what));
        // C1.
        if add(
            add(
                add(add(p.backing, p.side_bucket), p.claims_unpaid),
                add(p.committed, p.payables_unpaid),
            ),
            add(add(p.paid, p.burned), p.routed),
        ) != add(add(p.allocation, p.won), p.payables_in)
        {
            return bad("a pool's compartments are not its ledger identity");
        }
        // C2 and the obligations' half of C7.
        let (mut escrow, mut worst) = (0 as Amount, 0 as Amount);
        for ((bb, _), o) in &s.biz_obligations {
            if bb == b {
                escrow = add(escrow, o.locked);
                worst = add(worst, o.worst);
            }
        }
        if escrow != p.escrow_open {
            return bad("the escrow is not its obligation leaves'");
        }
        // C3.
        let mut unpaid: Amount = 0;
        for ((bb, _), c) in &s.biz_claims {
            if bb == b {
                unpaid = add(unpaid, c.owed);
            }
        }
        if unpaid != p.claims_unpaid {
            return bad("the funded claims do not agree with the ledger");
        }
        // C4.
        let mut payables: Amount = 0;
        for ((bb, _), due) in &s.biz_payables {
            if bb == b {
                payables = add(payables, *due);
            }
        }
        if payables != p.payables_unpaid {
            return bad("the payables do not agree with the ledger");
        }
        // C5 and C6.
        let mut debt: Amount = 0;
        for ((bb, entry), q) in &s.biz_queue {
            if bb != b {
                continue;
            }
            if *entry < p.queue_head || *entry >= p.queue_tail || q.owed == 0 {
                return bad("a queue entry is out of its order or owed nothing");
            }
            debt = add(debt, q.owed);
        }
        if debt != p.queue_debt || (debt > 0 && (p.backing > 0 || p.side_bucket > 0)) {
            return bad("the queue's debt is not its entries', or backing waits beside it");
        }
        let tracked = crate::vault::tracked_lp(p.backing, p.side_bucket, p.queue_debt);
        if (tracked < 0) != p.insolvent_since_ms.is_some() {
            return bad("pool insolvency clock disagrees with signed tracked_lp");
        }
        // C7.
        let mut exposure: Amount = 0;
        for ((bb, _), x) in &s.biz_exposure {
            if bb == b {
                exposure = add(exposure, *x);
            }
        }
        if p.exposure_open != worst || exposure != worst {
            return bad("open exposure is not the open obligations'");
        }
        // C8.
        if p.claimed > p.committed {
            return bad("holders claimed more than was committed");
        }
        // C9 and C10 read every account as if it had just settled (`biz::settled`): a holding
        // books its accruals lazily, but its entitlement is already the state's.
        let mut pending: BTreeMap<u64, u128> = BTreeMap::new();
        let mut eligible = 0u128;
        let mut accrued: Amount = 0;
        let mut fracs = 0u128;
        for ((bb, _), held) in &s.biz_accounts {
            if bb != b {
                continue;
            }
            let a = crate::biz::settled_with_cutoff(
                held,
                p.index,
                &s.biz_closes,
                *b,
                crate::biz::activation_cutoff(&s.params, p),
            );
            eligible = add(eligible, a.eligible);
            accrued = add(accrued, a.accrued);
            fracs = fracs.saturating_add(a.accrued_frac);
            for (period, units) in &a.pending {
                let bucket = pending.entry(*period).or_insert(0);
                *bucket = add(*bucket, *units);
            }
        }
        // C9: units conserve — issued is eligible plus pending, and each pending bucket is
        // its accounts' pending units of that period.
        let mut buckets = 0u128;
        for ((bb, period), units) in &s.biz_pending {
            if bb != b {
                continue;
            }
            if pending.remove(period) != Some(*units) {
                return bad("a pending bucket is not its accounts'");
            }
            buckets = add(buckets, *units);
        }
        let spot_biz = crate::spot::escrowed_tokens(s, crate::types::SpotAsset::Biz(*b));
        let ve_biz = crate::types::StakeToken::from_business(*b)
            .filter(|t| t.business_id() == Some(*b) || *b == crate::types::business_ids::MEME)
            .and_then(|t| s.ve_pools.get(&t))
            .map_or(0, |vp| vp.total_locked);
        let grad_biz =
            crate::graduation::escrowed_and_burned_tokens(s, crate::types::SpotAsset::Biz(*b));
        if !pending.is_empty()
            || add(
                add(add(add(eligible, buckets), spot_biz), ve_biz),
                grad_biz,
            ) != p.issued
            || eligible != p.supply
        {
            return bad("units issued are not the eligible supply and what is pending");
        }
        // C10: `(committed − claimed)·SCALE == Σ accrued·SCALE + Σ accrued_frac + carry`.
        // The unclaimed part of what was committed is owed, to the unit, either to an
        // account's accrued or to the fractions still below scale; nothing else may take it.
        let Some(rest) = (p.committed - p.claimed).checked_sub(accrued) else {
            return bad("accruals exceed what was committed and unclaimed");
        };
        if rest.saturating_mul(crate::biz::SCALE) != fracs.saturating_add(p.carry) {
            return bad("the index's accruals and carry are not what was committed");
        }
    }
    // A receipt is bound to the pool it names, which must exist.
    for key in s.biz_receipts.keys() {
        if !s.biz_pools.contains_key(&key.business) {
            return Err(Breach::Biz("a receipt names a pool that is not there"));
        }
    }
    // A match's sums never exceed its charged rake, and its records' attributed shares sum
    // to the running total (RAKE §5.3).
    for (key, m) in &s.biz_matches {
        if !s.biz_pools.contains_key(&key.0) {
            return Err(Breach::Biz("a match names a pool that is not there"));
        }
        if m.attributed > m.fees || m.fees > m.charged {
            return Err(Breach::Biz(
                "a match's attribution exceeds funded fees or fees exceed charged rake",
            ));
        }
        let sum = m.records.iter().fold(0u128, |a, r| add(a, r.attributed));
        if sum != m.attributed {
            return Err(Breach::Biz(
                "a match's records do not sum to its attributed total",
            ));
        }
    }
    Ok(())
}

/// Multi-asset external balance, bridge supply, and D-497 loss-claim cap invariants (D-505).
///
/// Checks:
/// - No zero-balance entry exists in `State::external_balances`.
/// - `sum(external_balances[(_, AssetId::USDC)]) == bridge.total_minted - bridge.total_burned`.
/// - `bridge.total_minted <= bridge.mint_cap`.
/// - If `loss_claim` is active, `claimed_total <= pool_cap`.
pub fn check_assets(s: &State) -> Result<(), Breach> {
    let mut usdc_sum: Amount = 0;
    for (&(_, asset), &bal) in &s.external_balances {
        if bal == 0 {
            return Err(Breach::Assets(
                "external_balances contains a zero-balance entry",
            ));
        }
        if asset == crate::types::AssetId::USDC {
            usdc_sum = add(usdc_sum, bal);
        }
    }
    let Some(net_usdc) = s.bridge.total_minted.checked_sub(s.bridge.total_burned) else {
        return Err(Breach::Assets("bridge.total_burned exceeds total_minted"));
    };
    if usdc_sum != net_usdc {
        return Err(Breach::Assets(
            "sum(external_balances[USDC]) disagrees with bridge.total_minted - total_burned",
        ));
    }
    if s.bridge.total_minted > s.bridge.mint_cap {
        return Err(Breach::Assets("bridge.total_minted exceeds bridge.mint_cap"));
    }
    if let Some(cfg) = s.loss_claim {
        if cfg.claimed_total > cfg.pool_cap {
            return Err(Breach::Assets("loss_claim.claimed_total exceeds pool_cap"));
        }
    }
    if let Some(cfg) = s.season1_points {
        let ceiling = crate::apply::season1_release_ceiling(cfg.pool_cap, cfg.launch_ms, s.time_ms);
        if cfg.claimed_total > cfg.pool_cap
            || cfg.claimed_total > ceiling
            || cfg.pool_cap > s.params.season1_points_mine
        {
            return Err(Breach::Assets(
                "season1_points.claimed_total exceeds pool_cap or linear 365-day ceiling",
            ));
        }
    }
    Ok(())
}

/// Curated ART single-state invariants (`ART-VERTICAL.md` §4.2, `art.rs`, D-505b):
///
/// - A1: for every release, `release.reserve == Σ_{i=0}^{active_supply-1} P(i)` identically.
/// - A2: `active_supply <= max_active`, `active_supply <= next_serial <= max_mints`, and
///   `active_supply == count(live tokens in release)`.
/// - A3: permanently burned serials are compacted into `art_burn_bitmap` (1 bit/serial) and removed
///   from `art_tokens`.
/// - A4: every live `(release_id, serial)` in `art_tokens` plus every set bit in `art_burn_bitmap`
///   is disjoint and forms a bijection with `1..=release.next_serial`.
/// - A5 (batch cleanliness): in-block ART mint/burn/buy batches are empty between blocks.
/// - A6: every release fee schedule satisfies `artist_bps <= total_bps <= 10_000`.
/// - A8 (zero-dilution): when the ART Business Pool (`BusinessId(4)`) runs with `1:1`
///   `AttributedRevenue` issuance, `pool.issued == pool.won`.
pub fn check_art(s: &State) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::Art(what));
    if !s.art_mint_batch.is_empty() || !s.art_burn_batch.is_empty() || !s.art_buy_batch.is_empty() {
        return bad("A5: an ART batch queue was not cleared at the end of the block");
    }
    // Count live tokens per release while checking A3, A4, and commit-reveal (`AUD-03`).
    let mut live_counts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut burned_counts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut expected_unrevealed: std::collections::BTreeSet<(u64, u32, u32)> =
        std::collections::BTreeSet::new();
    for (&(rel_id, serial), tok) in &s.art_tokens {
        let Some(rel) = s.art_releases.get(&rel_id) else {
            return bad("A4: an ART token names a release that does not exist");
        };
        if tok.release_id != rel_id
            || tok.serial != serial
            || serial == 0
            || serial > rel.next_serial
        {
            return bad("A4: an ART token key disagrees with its leaf or exceeds next_serial");
        }
        if tok.burned || crate::art::art_is_burned(s, rel_id, serial) {
            return bad("A3: a burned ART token still exists in art_tokens");
        }
        if tok.reveal_height <= tok.mint_height {
            return bad("AUD-03: an ART token has reveal_height <= mint_height");
        }
        if tok.ask_mode > crate::art::ASK_MODE_CURVE_PLUS {
            return bad("A4: an ART token has an unknown ask_mode");
        }
        if !tok.revealed && (tok.seed != [0u8; 32] || tok.listed) {
            return bad(
                "AUD-03: an unrevealed ART token has a non-zero seed or is listed",
            );
        }
        if !tok.listed
            && (tok.ask_mode != crate::art::ASK_MODE_FIXED
                || tok.ask_price != 0
                || tok.ask_fee_bps != 0)
        {
            return bad("A4: an unlisted ART token carries residual ask fields");
        }
        if tok.listed && tok.ask_mode == crate::art::ASK_MODE_FIXED && tok.ask_price == 0 {
            return bad("A4: a fixed-price ART listing has zero ask_price");
        }
        if !tok.revealed {
            expected_unrevealed.insert((tok.reveal_height, rel_id, serial));
        }
        *live_counts.entry(rel_id).or_insert(0) += 1;
    }
    // Check compact 1-bit-per-serial burn bitmap (D-505b).
    for (&(rel_id, word_idx), word) in &s.art_burn_bitmap {
        let Some(rel) = s.art_releases.get(&rel_id) else {
            return bad("A4: an ART burn bitmap word names a release that does not exist");
        };
        if *word == [0u8; 32] {
            return bad("A3: an ART burn bitmap contains an all-zero word");
        }
        for (byte_i, &b) in word.iter().enumerate() {
            if b == 0 {
                continue;
            }
            for bit in 0..8u32 {
                if (b & (1u8 << bit)) != 0 {
                    let Some(serial) = word_idx
                        .checked_mul(256)
                        .and_then(|v| v.checked_add((byte_i as u32) * 8 + bit + 1))
                    else {
                        return bad("A4: ART burn bitmap serial overflow");
                    };
                    if serial == 0
                        || serial > rel.next_serial
                        || s.art_tokens.contains_key(&(rel_id, serial))
                    {
                        return bad(
                            "A4: ART burn bitmap bit exceeds next_serial or collides with live token",
                        );
                    }
                    *burned_counts.entry(rel_id).or_insert(0) += 1;
                }
            }
        }
    }
    if s.art_unrevealed.len() != expected_unrevealed.len()
        || !s
            .art_unrevealed
            .iter()
            .all(|k| expected_unrevealed.contains(k))
    {
        return bad("AUD-03: art_unrevealed index disagrees with unrevealed ART tokens");
    }
    for (&rel_id, rel) in &s.art_releases {
        if rel.release_id != rel_id {
            return bad("A4: an ART release key disagrees with its release_id");
        }
        // A6 + curve parameter validity.
        if crate::art::validate_release(rel).is_err() {
            return bad("A6: an ART release has invalid curve or fee schedule parameters");
        }
        // A1 (V4.2 R8): exact backing solvency `reserve == curve_reserve + surplus_pool` and
        // `0` stranded on empty release (`active_supply == 0 => reserve == 0 && surplus_pool == 0`).
        let min_reserve = crate::art::reserve_at(rel, rel.active_supply);
        if min_reserve.is_none_or(|r| add(r, rel.surplus_pool) != rel.reserve) {
            return bad("A1: release reserve does not equal curve integral plus surplus_pool");
        }
        if rel.active_supply == 0 && (rel.surplus_pool != 0 || rel.reserve != 0) {
            return bad("A1: empty release retains stranded surplus or reserve");
        }
        // A2 & A4: Supply bounds and bijection of live + burned bits with `1..=next_serial`.
        let live_tokens = live_counts.get(&rel_id).copied().unwrap_or(0);
        let burned_tokens = burned_counts.get(&rel_id).copied().unwrap_or(0);
        if live_tokens.saturating_add(burned_tokens) != rel.next_serial {
            return bad("A4: ART live + burned token count does not equal next_serial");
        }
        if rel.active_supply > rel.max_active
            || rel.active_supply > rel.next_serial
            || rel.next_serial > rel.max_mints
            || rel.active_supply != live_tokens
        {
            return bad("A2: ART active_supply or next_serial violates release bounds");
        }
    }
    // On-chain ART dependency registry & chunk integrity.
    for (&dep_id, dep) in &s.art_dependencies {
        if dep.dep_id != dep_id || crate::art::validate_dependency_meta(dep).is_err() {
            return bad("A4: an on-chain ART dependency has invalid metadata or key mismatch");
        }
        if dep.sealed && !crate::art::verify_sealed_dependency(s, dep) {
            return bad("A4: a sealed on-chain ART dependency failed chunk/hash verification");
        }
    }
    for (&(dep_id, chunk_idx), chunk) in &s.art_dep_chunks {
        let Some(dep) = s.art_dependencies.get(&dep_id) else {
            return bad("A4: an ART dependency chunk references a missing dependency");
        };
        if chunk_idx >= dep.chunk_count
            || chunk.is_empty()
            || chunk.len() > crate::art::MAX_ART_CHUNK_BYTES
        {
            return bad("A4: an ART dependency chunk has an out-of-range index or invalid length");
        }
    }
    // On-chain ART release script & chunk integrity.
    for (&rel_id, script) in &s.art_release_scripts {
        let Some(rel) = s.art_releases.get(&rel_id) else {
            return bad("A4: an ART release script references a missing release");
        };
        if script.release_id != rel_id
            || script.code_hash_blake3 != rel.code_hash
            || crate::art::validate_release_script_meta(script).is_err()
        {
            return bad("A4: an ART release script has invalid metadata or code_hash mismatch");
        }
        if script.sealed && !crate::art::verify_sealed_release_script(s, script) {
            return bad(
                "A4: a sealed ART release script failed chunk/hash/dependency verification",
            );
        }
    }
    for (&(rel_id, chunk_idx), chunk) in &s.art_release_script_chunks {
        let Some(script) = s.art_release_scripts.get(&rel_id) else {
            return bad("A4: an ART release script chunk references a missing release script");
        };
        if chunk_idx >= script.chunk_count
            || chunk.is_empty()
            || chunk.len() > crate::art::MAX_ART_CHUNK_BYTES
        {
            return bad(
                "A4: an ART release script chunk has an out-of-range index or invalid length",
            );
        }
    }
    // A8: When the canonical ART Business Pool (`BusinessId(4)`) is on its initial 1:1
    // AttributedRevenue policy, issued units never exceed cumulative pool_fee (`won`), and match
    // it identically whenever settlement issuance is active (`timing != AtAccept`).
    if let Some(pool) = s.biz_pools.get(&crate::art::ART_BUSINESS_ID) {
        let r = pool.manifest.issuance_rule;
        let day0_seeded = if s.params.spot_genesis_pool_mine > 0 {
            s.params.spot_genesis_pool_mine.saturating_mul(2)
        } else {
            0
        };
        let fee_issued = pool.issued.saturating_sub(day0_seeded);
        if pool.manifest.policy_version == 1
            && r.basis == crate::biz::IssuanceBasis::AttributedRevenue
            && r.rate.num == r.rate.den
            && r.rate.den > 0
            && (pool.issued < day0_seeded
                || fee_issued > pool.won
                || (s.params.fee_mint_twap_bps == 0
                    && s.params.daily_fee_mint_cap_per_account == 0
                    && r.timing != crate::biz::IssuanceTiming::AtAccept
                    && fee_issued != pool.won))
        {
            return bad("A8: ART pool units issued diverged from cumulative pool_fee won");
        }
    }
    Ok(())
}

/// Curated ART cross-block invariants (`A2` monotone serials, `A3` permanent tombstones,
/// `A6` exact effect fee partitions, `A8` no self-match across shared owners).
fn check_art_block(before: &State, after: &State, effects: &[Effect]) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::Art(what));
    for (&rel_id, was) in &before.art_releases {
        let Some(now) = after.art_releases.get(&rel_id) else {
            return bad("A4: an ART release vanished");
        };
        if now.next_serial < was.next_serial
            || now.artist != was.artist
            || now.code_hash != was.code_hash
            || now.curve_kind != was.curve_kind
            || now.p0 != was.p0
            || now.p_cap != was.p_cap
            || now.param_a != was.param_a
            || now.param_b != was.param_b
            || now.max_active != was.max_active
            || now.max_mints != was.max_mints
            || now.mint_fee_bps != was.mint_fee_bps
            || now.burn_fee_bps != was.burn_fee_bps
            || now.artist_mint_bps != was.artist_mint_bps
            || now.artist_burn_bps != was.artist_burn_bps
            || now.secondary_fee_bps != was.secondary_fee_bps
            || now.artist_secondary_bps != was.artist_secondary_bps
            || now.reveal_delay_blocks != was.reveal_delay_blocks
        {
            return bad("A2: immutable ART release terms changed or next_serial went back");
        }
    }
    for (&key, was) in &before.art_tokens {
        let Some(now) = after.art_tokens.get(&key) else {
            if !crate::art::art_is_burned(after, key.0, key.1) {
                return bad("A4: an ART token vanished without being recorded in art_burn_bitmap");
            }
            continue;
        };
        if now.release_id != was.release_id
            || now.serial != was.serial
            || now.mint_height != was.mint_height
            || now.mint_price != was.mint_price
            || now.reveal_height != was.reveal_height
            || (was.revealed && (!now.revealed || now.seed != was.seed))
            || (!was.revealed && !now.revealed && now.seed != [0u8; 32])
        {
            return bad("A3: immutable ART token provenance changed");
        }
    }
    for (&wkey, &was_word) in &before.art_burn_bitmap {
        let Some(&now_word) = after.art_burn_bitmap.get(&wkey) else {
            return bad("A3: an ART burn bitmap word vanished");
        };
        for i in 0..32 {
            if (now_word[i] & was_word[i]) != was_word[i] {
                return bad("A3: a burned ART bit was cleared");
            }
        }
    }
    for (&dep_id, was) in &before.art_dependencies {
        let Some(now) = after.art_dependencies.get(&dep_id) else {
            return bad("A4: an on-chain ART dependency vanished");
        };
        if now.dep_id != was.dep_id
            || now.name_version != was.name_version
            || now.compression != was.compression
            || now.chunk_count != was.chunk_count
            || now.stored_bytes != was.stored_bytes
            || now.uncompressed_bytes != was.uncompressed_bytes
            || now.stored_blake3 != was.stored_blake3
            || now.stored_sha256 != was.stored_sha256
            || now.uncompressed_blake3 != was.uncompressed_blake3
            || now.uncompressed_sha256 != was.uncompressed_sha256
            || (was.sealed && !now.sealed)
        {
            return bad("A4: an on-chain ART dependency was mutated or unsealed");
        }
    }
    for (&key, was) in &before.art_dep_chunks {
        if after.art_dep_chunks.get(&key) != Some(was) {
            return bad("A4: a write-once ART dependency chunk vanished or mutated");
        }
    }
    for (&rel_id, was) in &before.art_release_scripts {
        let Some(now) = after.art_release_scripts.get(&rel_id) else {
            return bad("A4: an on-chain ART release script vanished");
        };
        if now.release_id != was.release_id
            || now.bundle_format != was.bundle_format
            || now.compression != was.compression
            || now.entry_point != was.entry_point
            || now.trait_schema != was.trait_schema
            || now.dependency_ids != was.dependency_ids
            || now.chunk_count != was.chunk_count
            || now.stored_bytes != was.stored_bytes
            || now.uncompressed_bytes != was.uncompressed_bytes
            || now.stored_blake3 != was.stored_blake3
            || now.stored_sha256 != was.stored_sha256
            || now.uncompressed_blake3 != was.uncompressed_blake3
            || now.uncompressed_sha256 != was.uncompressed_sha256
            || now.code_hash_blake3 != was.code_hash_blake3
            || now.code_hash_sha256 != was.code_hash_sha256
            || (was.sealed && !now.sealed)
        {
            return bad("A4: an on-chain ART release script was mutated or unsealed");
        }
    }
    for (&key, was) in &before.art_release_script_chunks {
        if after.art_release_script_chunks.get(&key) != Some(was) {
            return bad("A4: a write-once ART release script chunk vanished or mutated");
        }
    }
    for effect in effects {
        match effect {
            Effect::ArtMinted {
                release_id,
                base_price,
                total_fee,
                artist_fee,
                pool_fee,
                gross_cost,
                ..
            } => {
                if add(*artist_fee, *pool_fee) != *total_fee
                    || add(*base_price, *total_fee) != *gross_cost
                {
                    return bad("A6: ArtMinted fee partition or gross_cost mismatch");
                }
                if *release_id == crate::art::RELEASE1_ID && *artist_fee != 0 {
                    return bad("A6: Release 1 ArtMinted routed non-zero artist_fee (D-382)");
                }
            }
            Effect::ArtBurned {
                release_id,
                base_price,
                total_fee,
                artist_fee,
                pool_fee,
                net_proceeds,
                ..
            } => {
                if add(*artist_fee, *pool_fee) != *total_fee
                    || add(*net_proceeds, *total_fee) != *base_price
                {
                    return bad("A6: ArtBurned fee partition or net_proceeds mismatch");
                }
                if *release_id == crate::art::RELEASE1_ID && *artist_fee != 0 {
                    return bad("A6: Release 1 ArtBurned routed non-zero artist_fee (D-382)");
                }
            }
            Effect::ArtSold {
                release_id,
                buyer,
                seller,
                clearing_price,
                total_fee,
                artist_fee,
                pool_fee,
                mine_staker_fee,
                seller_proceeds,
                ..
            } => {
                let protocol_fee = total_fee.saturating_sub(*artist_fee);
                if add(add(*artist_fee, *pool_fee), *mine_staker_fee) != *total_fee
                    || add(*seller_proceeds, *total_fee) != *clearing_price
                    || *mine_staker_fee != protocol_fee / 2
                    || *pool_fee != protocol_fee - *mine_staker_fee
                {
                    return bad("A6: ArtSold fee partition or seller_proceeds mismatch");
                }
                if *release_id == crate::art::RELEASE1_ID && *artist_fee != 0 {
                    return bad("A6: Release 1 ArtSold routed non-zero artist_fee (D-382)");
                }
                if crate::art::owners_overlap(before, buyer, seller, after.height)
                    || crate::art::owners_overlap(after, buyer, seller, after.height)
                {
                    return bad("A8: ArtSold matched buyer and seller sharing an owner");
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Jackpot pools (`jackpot.rs`): each holds exactly what it took in less what it paid
/// (`balance + reserve + won + ended = fed + rolled_in`), stands below its ceiling, has terms a
/// pool may have and keeps at most `LAST` last players; a book that feeds a pool is at a game
/// that has one, and feeds exactly its pool's fraction of its stake at acceptance.
fn check_pools(s: &State) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::House(what));
    for pool in s.house_pools.values() {
        if add(add(pool.balance, pool.reserve), add(pool.won, pool.ended))
            != add(pool.fed, pool.rolled_in)
        {
            return bad("a jackpot pool holds other than what it took in less what it paid");
        }
        if pool.balance >= pool.terms.ceiling
            || !crate::jackpot::terms_ok(&pool.terms)
            || pool.last.len() > crate::jackpot::LAST
        {
            return bad(
                "a jackpot pool stands at or past its ceiling, or its terms are not a pool's",
            );
        }
    }
    for round in s.house_rounds.values() {
        if round.feed > 0 && !s.house_pools.contains_key(&round.game) {
            return bad("a book feeds a pool its game does not have");
        }
    }
    Ok(())
}

/// The Hearth (`hearth.rs`): it holds what was given less what was taken, the light left what
/// was left less what the closes paid, and no account's day has taken and shared more than the
/// expected cost it paid that day.
fn check_hearth(s: &State) -> Result<(), Breach> {
    let h = &s.hearth;
    if add(h.balance, h.taken) != h.given {
        return Err(Breach::House(
            "the Hearth holds other than what was given less what was taken",
        ));
    }
    if add(h.left, h.left_paid) != h.left_given {
        return Err(Breach::House(
            "the light left holds other than what was left less what the closes paid",
        ));
    }
    // A day's `taken` counts what the Hearth paid it, by take or by share of the light left.
    let taken = s
        .house_days
        .values()
        .fold(0, |a: Amount, t| add(a, t.taken));
    if taken > add(h.taken, h.left_paid) || s.house_days.values().any(|t| t.taken > t.cost) {
        return Err(Breach::House(
            "an account took from the Hearth more than the expected cost it paid",
        ));
    }
    Ok(())
}

/// The forward's own invariants (GDD 9.5; `docs/build/FORWARD-BUILD.md`, section 4):
///
/// - the pot is the sets outstanding times a set's MINE, and what Buy shares are owed for steps;
/// - every set has exactly one Buy share and one Sell share, counting the accounts', the
///   pool's, the maker's and the bank's;
/// - the accounts' shares and what they are owed are exactly what the positions say;
/// - a settled contract holds at least what its positions will be paid;
/// - a pool has both sides or neither, and nobody holds a Buy and a Sell share together.
fn check_forward(s: &State) -> Result<(), Breach> {
    use crate::forward::{buy_pay, sell_pay, set_of};
    let f = &s.forward;
    let bad = |what: &'static str| Err(Breach::Forward(what));
    if !s.params.forward.on() {
        return if f.contract == 0
            && s.positions.is_empty()
            && s.settled.is_empty()
            && s.fwd_queue.is_empty()
            && s.fwd_obligations.is_empty()
        {
            Ok(())
        } else {
            bad("a forward exists where the chain has none")
        };
    }
    // NDF house maker vault conservation: maker cash, winner payouts, surplus sweeps, and capital
    // deployed to the pot equal genesis+funding allocation, income, and capital returned from pot.
    if add(
        add(f.maker, f.vault_paid),
        add(f.vault_distributed, f.maker_to_pot),
    ) != add(add(f.vault_allocation, f.vault_income), f.maker_from_pot)
    {
        return bad("maker backing moved outside the vault rules");
    }
    // D-307: NDF is a pure passive AMM with zero house obligations or queue debt (PERP is the sole
    // trading house).
    if !s.fwd_obligations.is_empty()
        || !s.fwd_queue.is_empty()
        || f.queue_debt != 0
        || f.open_profit != 0
    {
        return bad("NDF passive AMM cannot hold house obligations or queue debt");
    }
    crate::forward::as_vault(f)
        .check_queue_and_status(&s.fwd_queue, 0)
        .map_err(Breach::Forward)?;
    if f.vault_status == crate::vault::VaultStatus::Retired && f.open {
        return bad("a retired forward vault still holds an open contract");
    }
    if f.contract == 0 || f.floor == 0 || f.set != set_of(f.floor) || f.set == 0 {
        return bad("the contract has no floor, or its set is not its floor's");
    }
    let sets_mine = f.sets.checked_mul(f.set);
    if sets_mine.and_then(|mine| mine.checked_add(f.owed)) != Some(f.pot) {
        return bad("the pot is not the sets outstanding and what is owed");
    }
    let buy = add(
        add(f.held_buy, f.pool_buy),
        add(add(f.kept_buy, f.bank.buy), s.mm_guard.ndf_buy),
    );
    let sell = add(
        add(f.held_sell, f.pool_sell),
        add(add(f.kept_sell, f.bank.sell), s.mm_guard.ndf_sell),
    );
    if buy != f.sets || sell != f.sets {
        return bad("a set does not have one Buy share and one Sell share");
    }
    if (f.pool_buy == 0) != (f.pool_sell == 0) {
        return bad("the pool has one empty side");
    }
    if (f.kept_buy > 0 && f.kept_sell > 0)
        || (f.bank.buy > 0 && f.bank.sell > 0)
        || (s.mm_guard.ndf_buy > 0 && s.mm_guard.ndf_sell > 0)
    {
        return bad("the maker, bank, or MM guard holds a set as shares");
    }
    if !f.open && (f.sets != 0 || f.pot != 0) {
        return bad("a contract that is not open holds MINE");
    }
    if f.prices.len() > s.params.forward.window_days as usize {
        return bad("more daily prices are kept than the window");
    }
    // Positions: (buy, sell, owed for steps, payout) summed for each contract.
    let mut sums: BTreeMap<u32, [Amount; 4]> = BTreeMap::new();
    for pos in s.positions.values() {
        if (pos.buy == 0 && pos.sell == 0) || (pos.buy > 0 && pos.sell > 0) {
            return bad("a position is empty, or holds a set as shares");
        }
        let (set, pay) = if pos.contract == f.contract && f.open {
            (f.set, 0)
        } else {
            let Some(record) = s.settled.get(&pos.contract) else {
                return bad(
                    "a position is of a contract that neither is open nor waits to be paid",
                );
            };
            let pay = add(
                buy_pay(pos.buy, record.set, record.floor, record.price),
                sell_pay(pos.sell, record.set, record.floor, record.price),
            );
            (record.set, pay)
        };
        if pos.set < set {
            return bad("a position's set is under its contract's");
        }
        let owed = pos.buy.saturating_mul(pos.set - set);
        let sum = sums.entry(pos.contract).or_insert([0; 4]);
        *sum = [
            add(sum[0], pos.buy),
            add(sum[1], pos.sell),
            add(sum[2], owed),
            add(sum[3], pay),
        ];
    }
    let open = if f.open {
        sums.remove(&f.contract).unwrap_or([0; 4])
    } else {
        [0; 4]
    };
    if open[0] != f.held_buy || open[1] != f.held_sell || open[2] != f.owed {
        return bad("the accounts' shares or what they are owed is not what the positions say");
    }
    for (contract, record) in &s.settled {
        let sum = sums.remove(contract).unwrap_or([0; 4]);
        if sum[0] != record.buy
            || sum[1] != record.sell
            || sum[2] != record.owed
            || (record.buy == 0 && record.sell == 0)
            || *contract > f.contract
            || (*contract == f.contract && f.open)
        {
            return bad("a settled contract's record is not what its positions say");
        }
        if record.pot < add(sum[2], sum[3]) {
            return bad("a settled contract holds less than its positions will be paid");
        }
    }
    if !sums.is_empty() {
        return bad("a position is of a contract that neither is open nor waits to be paid");
    }
    Ok(())
}

/// All Embers the state holds, wherever they are.
pub fn total_embers(s: &State) -> Amount {
    let mut total: Amount = 0;
    for account in s.accounts.values() {
        total = add(total, account.embers);
    }
    for waiting in s.waiting.values() {
        if waiting.sell == Asset::Ember {
            total = add(total, waiting.amount);
        }
    }
    for order in &s.batch {
        if order.sell == Asset::Ember
            && !matches!(order.owner, crate::state::OrderOwner::Waiting(_))
        {
            total = add(total, order.amount);
        }
    }
    add(
        add(total, add(s.pool.embers, s.bank.embers)),
        add(
            s.incentives,
            add(s.revenue.embers_today, s.revenue.embers_closed),
        ),
    )
}

/// What the mint rule has issued less what was burned: the first block's shares (the LP pool's,
/// the house's, the investors' and the team's), MINE mined
/// by work, the treasury's equal credit, shares that have landed and are not yet final, and what
/// voided shares could not give back.
pub fn issued_mine(s: &State) -> Amount {
    add(
        add(
            add(s.supply.genesis, s.supply.mined),
            s.supply.treasury_credit,
        ),
        add(s.supply.unchecked, s.supply.owed),
    ) - s.supply.burned
}

/// Whether a table's buy-in is its tier's at some point of the ladder's descent so far: a table
/// seated before a move keeps the buy-in it was seated at (invariant 16).
fn on_ladder(s: &State, tier: u8, buy_in: Amount) -> bool {
    let Some(opening) = s.params.tiers.get(tier as usize).copied() else {
        return false;
    };
    (0..=s.ladder.moves).any(|moves| opening / crate::state::ladder_divisor(moves) == buy_in)
}

/// The PERP product's invariants (PERP-PRODUCT §5.5/§6.6): every market's `oi_*`, `worst_sum`
/// and `positions` are exactly its open positions' sums; every position is its pool's
/// obligation and its index row (and the reverse); and the per-market `worst_sum` is the
/// pool's `biz_exposure` for the product.
fn check_perp(s: &State) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::Perp(what));
    for (product, mkt) in &s.perp_markets {
        let (mut oi_long, mut oi_short, mut worst, mut n) =
            (0 as Amount, 0 as Amount, 0 as Amount, 0u32);
        for ((b, obligation), pos) in &s.perp_positions {
            if pos.market != *product {
                continue;
            }
            if *b != mkt.business {
                return bad("a position sits on a pool its market does not name");
            }
            let Some(ob) = s.biz_obligations.get(&(*b, *obligation)) else {
                return bad("a position has no obligation");
            };
            if ob.product != *product {
                return bad("an obligation and its position disagree on the listing");
            }
            match pos.side {
                crate::underlier::FillSide::Long => oi_long = add(oi_long, pos.notional),
                crate::underlier::FillSide::Short => oi_short = add(oi_short, pos.notional),
            }
            worst = add(worst, ob.worst);
            n += 1;
            let row = (
                *product,
                pos.contract,
                match pos.side {
                    crate::underlier::FillSide::Long => 0,
                    crate::underlier::FillSide::Short => 1,
                },
                pos.boundary,
                *obligation,
            );
            if !s.perp_open.contains_key(&row) {
                return bad("a position is missing its index row");
            }
        }
        if oi_long != mkt.oi_long || oi_short != mkt.oi_short {
            return bad("the market's open interest is not its positions'");
        }
        if worst != mkt.worst_sum || n != mkt.positions {
            return bad("the market's worst or count is not its positions'");
        }
        if s.biz_exposure
            .get(&(mkt.business, *product))
            .copied()
            .unwrap_or(0)
            != mkt.worst_sum
        {
            return bad("the market's worst is not the pool's exposure for it");
        }
    }
    // The reverse joins: every index row has a position that agrees, and every obligation on
    // a PERP listing's product has its product leaf.
    for ((market, contract, sb, boundary, obligation), _) in &s.perp_open {
        let Some(mkt) = s.perp_markets.get(market) else {
            return bad("an index row sits on a market the state does not have");
        };
        let Some(pos) = s.perp_positions.get(&(mkt.business, *obligation)) else {
            return bad("an index row has no position");
        };
        let side = match sb {
            0 => crate::underlier::FillSide::Long,
            1 => crate::underlier::FillSide::Short,
            _ => return bad("an index row's side bit is not a side"),
        };
        if pos.market != *market
            || pos.contract != *contract
            || pos.side != side
            || pos.boundary != *boundary
        {
            return bad("an index row and its position disagree");
        }
    }
    for ((b, obligation), ob) in &s.biz_obligations {
        if s.perp_markets.contains_key(&ob.product)
            && !s.perp_positions.contains_key(&(*b, *obligation))
        {
            return bad("a PERP obligation has no product leaf");
        }
    }
    Ok(())
}

/// Unified vote-escrow and zero-burn invariants (D-495).
fn check_ve_staking(s: &State) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::VeStaking(what));
    if s.params.fee_router_enabled && s.supply.burned != 0 {
        return bad("MINE burned while D-495 zero-burn fee router is enabled");
    }
    if s.params.fee_router_enabled && (s.revenue.mine_today != 0 || s.revenue.mine_closed != 0) {
        return bad("legacy revenue.mine_today/mine_closed nonzero while D-495 fee router is enabled");
    }
    let mut locked_sums: BTreeMap<crate::types::StakeToken, Amount> = BTreeMap::new();
    let mut claim_sums: BTreeMap<crate::types::StakeToken, Amount> = BTreeMap::new();
    for ((token, who), lock) in &s.ve_locks {
        if lock.amount == 0
            || s.is_service_key(who)
            || (s.is_project_key(who) && !s.custody.contains_key(who))
        {
            return bad("empty vote-escrow lock or non-custody project key lock");
        }
        let l = locked_sums.entry(*token).or_insert(0);
        *l = add(*l, lock.amount);
        let c = claim_sums.entry(*token).or_insert(0);
        *c = add(*c, lock.claimable_mine);
    }
    for (token, pool) in &s.ve_pools {
        if pool.claimed_fees > pool.materialized_fees {
            return bad("ve pool claimed_fees exceeds materialized_fees");
        }
        if pool.materialized_fees > pool.settled_fees {
            return bad("ve pool materialized_fees exceeds settled_fees");
        }
        if locked_sums.remove(token).unwrap_or(0) != pool.total_locked {
            return bad("ve pool total_locked disagrees with lock leaves");
        }
        if claim_sums.remove(token).unwrap_or(0) != pool.materialized_fees - pool.claimed_fees {
            return bad("ve pool unclaimed materialized fees disagree with lock claimable balances");
        }
    }
    if !locked_sums.is_empty() || !claim_sums.is_empty() {
        return bad("ve lock exists without matching ve pool");
    }
    Ok(())
}

/// The invariants that hold of a single state.
pub fn check_state(s: &State) -> Result<(), Breach> {
    let p = &s.params;
    // 1. Supply.
    let (held, issued) = (total_mine(s), issued_mine(s));
    if held != issued {
        return Err(Breach::Supply { held, issued });
    }
    check_house(s)?;
    check_biz(s)?;
    check_perp(s)?;
    check_art(s)?;
    check_assets(s)?;
    check_ve_staking(s)?;
    if !s.meme_batch.is_empty() || !s.meme_ticker_batch.is_empty() {
        return Err(Breach::Batch);
    }
    check_quoting_vault(s)?;
    check_odds_book(s)?;
    if !crate::meme_curve::valid(s) {
        return Err(Breach::Unruly);
    }
    // Verify `spot_limit_index` matches `spot_limits` exactly (D-505).
    if s.spot_limit_index.len() != s.spot_limits.len()
        || !s
            .spot_limits
            .iter()
            .all(|((asset, who), lim)| s.spot_limit_index.contains(&(*asset, lim.side, lim.price_key, *who)))
    {
        return Err(Breach::Spot("spot_limit_index disagrees with spot_limits"));
    }
    // Verify `spot_lp_maturities` matches pending entries in `spot_lp_rewards` exactly (`FR24-035`).
    let pending_lp_count = s
        .spot_lp_rewards
        .iter()
        .filter(|(_, r)| r.pending_shares > 0)
        .count();
    if s.spot_lp_maturities.len() != pending_lp_count
        || !s.spot_lp_rewards.iter().all(|((asset, who), rew)| {
            rew.pending_shares == 0
                || s.spot_lp_maturities
                    .contains(&(*asset, rew.pending_eligible_epoch, *who))
        })
    {
        return Err(Breach::Spot(
            "spot_lp_maturities disagrees with spot_lp_rewards",
        ));
    }
    // 1. Never more than all MINE: `all_mine` beside the EDGE house's allocation is one billion
    // (GDD 9.1, D-304 revised + D-307).
    if issued > p.all_mine + p.house.allocation
        || s.supply.genesis
            != p.pool_mine
                + p.perp_house_mine
                + p.spot_liquidity_mine
                + p.mm_guard_mine
                + p.bots_genesis_mine
                + p.treasury_genesis_mine
                + p.spot_genesis_total_mine()
                + p.grad_treasury_mine
                + p.house.allocation
                + p.investors_mine
                + p.team_mine
                + p.loss_claim_mine
                + p.season1_points_mine
                + p.faucet_reserve
    {
        return Err(Breach::Supply { held, issued });
    }
    // 2 and 15. The mined total never passes its effective cap.
    let landed_or_mined = add(
        add(s.supply.mined, s.supply.unchecked),
        add(s.supply.owed, s.mining.pending),
    );
    if p.treasury_equal_credit {
        let credit_room = p.mined_cap - p.faucet_reserve;
        if landed_or_mined > p.mined_cap
            || s.supply.treasury_credit != s.supply.mined.min(credit_room)
        {
            return Err(Breach::Schedule);
        }
    } else if landed_or_mined > p.effective_mined_cap() || s.supply.treasury_credit != 0 {
        return Err(Breach::Schedule);
    }
    // D-486 issuance-linked release: investors and team vest in exact lockstep with checked
    // public mining (`floor(total * supply.mined / effective_mined_cap)`).
    let vest_cap = p.effective_mined_cap();
    if vest_cap > 0 {
        let inv_target = mul_div(p.investors_mine, s.supply.mined, vest_cap);
        let team_target = mul_div(p.team_mine, s.supply.mined, vest_cap);
        let inv_vested = s.rule_balance(RuleAccount::InvestorsVested);
        let team_vested = s.rule_balance(RuleAccount::TeamVested);
        let inv_locked = s.rule_balance(RuleAccount::Investors);
        let team_locked = s.rule_balance(RuleAccount::Team);
        if s.investors_vested_total != inv_target
            || s.team_vested_total != team_target
            || add(inv_locked, s.investors_vested_total) > p.investors_mine
            || add(team_locked, s.team_vested_total) > p.team_mine
            || inv_vested > s.investors_vested_total
            || team_vested > s.team_vested_total
        {
            return Err(Breach::Schedule);
        }
    } else if s.investors_vested_total != 0 || s.team_vested_total != 0 {
        return Err(Breach::Schedule);
    }
    // 3. Provisional shares: what the supply counts as unchecked, owed and waiting is exactly
    // what the hours not yet final hold; an account's count of open hours is exact; it has in
    // play, unchecked, no more than it has had checked; and with no hour open nothing it holds
    // is provisional.
    let (mut unchecked, mut owed, mut pending) = (0 as Amount, 0 as Amount, 0 as Amount);
    let mut open_hours: BTreeMap<AccountId, u32> = BTreeMap::new();
    for ((epoch, id), share) in &s.shares {
        if *epoch < s.mining.next_epoch {
            return Err(Breach::Provisional(*id));
        }
        unchecked = add(unchecked, share.landed);
        owed = add(owed, share.withheld);
        pending = add(pending, share.waiting);
        if share.landed > 0 {
            *open_hours.entry(*id).or_insert(0) += 1;
        }
    }
    for (id, account) in &s.accounts {
        owed = add(owed, account.debt);
        if account.open_shares != open_hours.get(id).copied().unwrap_or(0)
            || account.in_play > account.checked
            || (account.open_shares == 0 && (account.fresh != 0 || account.in_play != 0))
            || (account.checked == 0 && account.fresh != 0)
            || account.fresh > account.mine
        {
            return Err(Breach::Provisional(*id));
        }
    }
    if unchecked != s.supply.unchecked || owed != s.supply.owed || pending != s.mining.pending {
        return Err(Breach::Schedule);
    }
    // 12. Exactly the first block's Embers, less those destroyed; after the last batch, none.
    let (held, expected) = (total_embers(s), s.supply.embers - s.supply.embers_destroyed);
    if held != expected || (s.ending.done && held != 0) {
        return Err(Breach::Embers { held, expected });
    }
    // 4 and 12. The project's named keys hold no Embers; only the treasury among them holds MINE.
    for key in core::iter::once(&p.keys.treasury)
        .chain(&p.keys.bots)
        .chain(&p.keys.fleet)
        .chain(core::iter::once(&p.keys.faucet_operator))
    {
        let service = *key != p.keys.treasury;
        if let Some(account) = s.accounts.get(key) {
            if account.embers != 0
                || s.waiting.contains_key(key)
                || (service && (account.mine != 0 || account.bound != 0))
            {
                return Err(Breach::Balances(*key));
            }
        }
        if service && s.stakes.contains_key(key) {
            return Err(Breach::Stake(*key));
        }
    }
    // 6. Held buy-ins and table pools.
    let mut open: BTreeMap<AccountId, u32> = BTreeMap::new();
    let mut count = |payee: Payee| {
        if let Payee::Session(key) | Payee::Mandate(key) = payee {
            *open.entry(key).or_insert(0) += 1;
        }
    };
    for ((lobby, _), hold) in &s.holds {
        let tier = s.buy_in(lobby.tier);
        let bound_ok = hold.bound == 0
            || (lobby.kind() == TableKind::Lowest && matches!(hold.payee, Payee::Account(_)));
        if tier != Some(hold.amount) || hold.bound > hold.amount || !bound_ok {
            return Err(Breach::Held);
        }
        count(hold.payee);
    }
    for table in s.tables.values() {
        let seats = table.seats.len();
        if seats < p.min_seats as usize
            || seats > p.max_seats as usize
            || table.pool != table.buy_in * seats as Amount
            || !on_ladder(s, table.lobby.tier, table.buy_in)
        {
            return Err(Breach::Held);
        }
        // 6. A house seat never sits in a private room, and a table with more house seats than a
        // game's minimum is a waiting table: at the lowest tier, beside a grant's bound MINE.
        let house = table
            .seats
            .iter()
            .filter(|seat| seat.payee == Payee::Bots)
            .count();
        let waiting_ok = table.kind == TableKind::Lowest
            && table
                .seats
                .iter()
                .all(|seat| seat.payee == Payee::Bots || seat.bound > 0);
        if (house > 0 && table.kind == TableKind::Room)
            || (house > p.house_seats_most as usize && !waiting_ok)
        {
            return Err(Breach::Held);
        }
        for seat in &table.seats {
            if seat.bound > table.buy_in {
                return Err(Breach::Held);
            }
            count(seat.payee);
        }
    }
    // 9. A session key never holds more than its budget; every delegation's count is exact.
    for (key, session) in &s.sessions {
        if (session.agent_bps == 0 && session.escrow > session.funded)
            || open.get(key).copied().unwrap_or(0) != session.open
        {
            return Err(Breach::Session(*key));
        }
    }
    if open.keys().any(|key| !s.sessions.contains_key(key)) {
        return Err(Breach::Held);
    }
    // 11. No empty stakes.
    for (id, stake) in &s.stakes {
        if stake.staked == 0 && stake.leaving == 0 {
            return Err(Breach::Stake(*id));
        }
    }
    // 13. The pool keeps both reserves until the Ember ends.
    if !s.ember_ended() && (s.pool.embers == 0 || s.pool.mine == 0) {
        return Err(Breach::Pool);
    }
    check_forward(s)?;
    // The batch is cleared in its block, and the index of waiting swaps mirrors the swaps.
    if !s.batch.is_empty()
        || s.waiting.len() != s.waiting_sell_embers.len() + s.waiting_sell_mine.len()
    {
        return Err(Breach::Batch);
    }
    for (id, w) in &s.waiting {
        let indexed = match w.sell {
            Asset::Ember => s.waiting_sell_embers.contains(&(w.price_key, *id)),
            Asset::Mine => s.waiting_sell_mine.contains(&(w.price_key, *id)),
        };
        if !indexed || w.amount == 0 {
            return Err(Breach::Batch);
        }
    }
    check_spot(s)?;
    check_graduation(s)?;
    check_mm_guard(s)?;
    check_keys(s)
}

/// 4-Phase Drop Graduation invariants (`graduation.rs`): escrow, commit counts, and stage consistency.
fn check_graduation(s: &State) -> Result<(), Breach> {
    let bad = |what: &'static str| Err(Breach::Graduation(what));
    if !s.params.drop_graduation_enabled {
        if !s.drop_graduations.is_empty() || !s.grad_commits.is_empty() {
            return bad("graduation state present while disabled");
        }
        return Ok(());
    }
    let mut commit_sums: BTreeMap<crate::types::SpotAsset, (u32, Amount)> = BTreeMap::new();
    for ((asset, _), rec) in &s.grad_commits {
        if rec.locked_qty == 0 || !s.drop_graduations.contains_key(asset) {
            return bad("zero or orphan graduation commit");
        }
        let entry = commit_sums.entry(*asset).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = add(entry.1, rec.locked_qty);
    }
    for (asset, grad) in &s.drop_graduations {
        let (cnt, esc_sum) = commit_sums.remove(asset).unwrap_or((0, 0));
        if cnt != grad.commit_count || esc_sum != grad.escrowed_drop {
            return bad("graduation commit count or escrowed_drop mismatch");
        }
        if grad.grad_escrow_mine > grad.auction_budget {
            return bad("grad_escrow_mine exceeds auction_budget");
        }
        match grad.stage {
            crate::graduation::GradStage::EarnOnly => {
                if cnt != 0 || esc_sum != 0 {
                    return bad("EarnOnly drop retains auction commits");
                }
                if s.spot_pools.contains_key(asset) {
                    return bad("SpotPool exists before graduation cleared");
                }
            }
            crate::graduation::GradStage::AuctionCommit
            | crate::graduation::GradStage::AuctionReveal => {
                if s.spot_pools.contains_key(asset) {
                    return bad("SpotPool exists before graduation cleared");
                }
            }
            crate::graduation::GradStage::Graduated => {
                if cnt != 0
                    || esc_sum != 0
                    || grad.grad_escrow_mine != 0
                    || !s.spot_pools.contains_key(asset)
                {
                    return bad("Graduated drop invariant violated");
                }
            }
        }
    }
    if !commit_sums.is_empty() {
        return bad("orphan graduation commits");
    }
    Ok(())
}

/// Rule-bound market-maker rebalancing guard invariants (`mm_guard.rs`, D-307).
fn check_mm_guard(s: &State) -> Result<(), Breach> {
    let g = &s.mm_guard;
    let p = &s.params.mm_guard;
    if p.enabled {
        if g.window_used > p.window_budget_mine {
            return Err(Breach::MmGuard("MM guard exceeded per-window budget cap"));
        }
        for (venue, vs) in &g.venues {
            if vs.window_used > crate::mm_guard::venue_window_budget(p, *venue) {
                return Err(Breach::MmGuard(
                    "MM guard exceeded per-venue window budget cap",
                ));
            }
        }
    } else if g.window_used > 0 || g.total_actions > 0 {
        return Err(Breach::MmGuard("MM guard acted while disabled"));
    }
    if g.ndf_buy > 0 && g.ndf_sell > 0 {
        return Err(Breach::MmGuard("MM guard holds opposing NDF shares"));
    }
    if g.spot_inventory.values().any(|&v| v == 0) {
        return Err(Breach::MmGuard("MM guard has zero spot inventory entry"));
    }
    Ok(())
}

/// Drop-token spot market invariants S1–S7 (`spot.rs`).
fn check_spot(s: &State) -> Result<(), Breach> {
    if !s.spot_batch.is_empty() {
        return Err(Breach::Spot("spot batch was not cleared at block end"));
    }
    let mut lp_sums: BTreeMap<crate::types::SpotAsset, u128> = BTreeMap::new();
    for ((asset, _), shares) in &s.spot_lp {
        if *shares == 0 || !s.spot_pools.contains_key(asset) {
            return Err(Breach::Spot("zero or orphan LP share entry"));
        }
        let sum = lp_sums.entry(*asset).or_insert(0);
        *sum = add(*sum, *shares);
    }
    for (asset, pool) in &s.spot_pools {
        if pool.fee_bps > crate::spot::MAX_FEE_BPS || pool.holder_fee_bps > pool.fee_bps {
            return Err(Breach::Spot("spot pool fee schedule out of bounds"));
        }
        if let crate::types::SpotAsset::Biz(b) = asset {
            let Some(biz_pool) = s.biz_pools.get(b) else {
                return Err(Breach::Spot("spot pool references missing business pool"));
            };
            if !biz_pool.manifest.ownership_asset.transferable {
                return Err(Breach::Spot(
                    "spot pool exists for non-transferable business pool",
                ));
            }
        }
        let holder_shares = lp_sums.get(asset).copied().unwrap_or(0);
        if pool.lp_supply == 0 {
            if holder_shares != 0 {
                return Err(Breach::Spot("spot LP supply does not match holder shares"));
            }
        } else if pool.lp_supply < crate::spot::MINIMUM_LIQUIDITY
            || add(holder_shares, crate::spot::MINIMUM_LIQUIDITY) != pool.lp_supply
        {
            return Err(Breach::Spot("spot LP supply does not match holder shares"));
        }
        // Two-asset custody invariant: either empty (both reserves 0 and lp_supply 0) or seeded
        // with BOTH real MINE and real drop tokens (no MINE-only or token-only pool).
        let both_zero = pool.mine_reserve == 0 && pool.token_reserve == 0;
        let both_positive = pool.mine_reserve > 0 && pool.token_reserve > 0;
        if (pool.lp_supply == 0 && !both_zero) || (pool.lp_supply > 0 && !both_positive) {
            return Err(Breach::Spot(
                "spot pool reserves must hold both assets when seeded or both zero when empty",
            ));
        }
        let mut eligible_sum: u128 = 0;
        for ((ra, who), rew) in &s.spot_lp_rewards {
            if ra == asset {
                let total_held = s.spot_lp.get(&(*ra, *who)).copied().unwrap_or(0);
                if add(rew.eligible_shares, rew.pending_shares) > total_held {
                    return Err(Breach::Spot("spot LP reward shares exceed LP balance"));
                }
                eligible_sum = add(eligible_sum, rew.eligible_shares);
            }
        }
        if eligible_sum != pool.lp_eligible_shares {
            return Err(Breach::Spot(
                "spot pool lp_eligible_shares disagrees with spot_lp_rewards",
            ));
        }
    }
    for ((asset, _), lim) in &s.spot_limits {
        if lim.amount == 0 || lim.min_out == 0 || !s.spot_pools.contains_key(asset) {
            return Err(Breach::Spot("invalid or orphan spot limit order"));
        }
    }
    Ok(())
}

/// Shared protocol quoting vault, HIP-2 SPOT ladder, and D-495 maker rebate cap invariants.
fn check_quoting_vault(s: &State) -> Result<(), Breach> {
    if s.quoting_vault.vault_fee_bps > crate::fee_split::MAX_VAULT_FEE_BPS
        || s.quoting_vault.maker_rebate_bps > crate::fee_split::MAX_MAKER_REBATE_BPS
    {
        return Err(Breach::MmGuard(
            "protocol vault fee or maker rebate share exceeds published ceiling",
        ));
    }
    for vm in s.vault_markets.values() {
        if vm.max_mine_inventory == 0
            || vm.deployed_mine > vm.max_mine_inventory
            || (vm.max_base_inventory > 0 && vm.base_inventory > vm.max_base_inventory)
        {
            return Err(Breach::MmGuard(
                "protocol vault deployed inventory exceeds per-market cap",
            ));
        }
    }
    for ladder in s.spot_ladders.values() {
        if ladder.active && ladder.refresh_ms < crate::quoting_vault::HIP2_MIN_REFRESH_MS {
            return Err(Breach::Spot(
                "HIP-2 SPOT ladder refresh interval below 3 seconds",
            ));
        }
        let bids_mine = ladder
            .bids
            .iter()
            .fold(0u128, |acc, r| add(acc, r.escrow_mine));
        let asks_base = ladder
            .asks
            .iter()
            .fold(0u128, |acc, r| add(acc, r.size_base));
        if bids_mine > ladder.bid_mine_escrow || asks_base > ladder.ask_token_escrow {
            return Err(Breach::Spot(
                "HIP-2 SPOT ladder rungs exceed escrowed balances",
            ));
        }
        if ladder.bid_mine_escrow == 0 && !ladder.bids.is_empty() {
            return Err(Breach::Spot(
                "HIP-2 SPOT ladder posted bids without quote MINE seed",
            ));
        }
    }
    Ok(())
}

/// ODDS v1 order book collateral and share conservation invariants.
fn check_odds_book(s: &State) -> Result<(), Breach> {
    for (&mid, m) in &s.odds_markets {
        if m.id != mid || m.taker_fee_bps > crate::odds_book::MAX_ODDS_FEE_BPS {
            return Err(Breach::Unruly);
        }
        if m.resolution.is_some() {
            // No resting orders may remain after resolution.
            if s.odds_orders.keys().any(|(om, _)| *om == mid) {
                return Err(Breach::Unruly);
            }
            if m.vault_yes != 0 || m.vault_no != 0 {
                return Err(Breach::Unruly);
            }
        } else {
            // While open, Yes and No share totals across positions, resting sells, and vault match
            // `open_interest`, and `collateral_escrow == open_interest`.
            let mut yes_sum = m.vault_yes;
            let mut no_sum = m.vault_no;
            for ((pm, _), pos) in &s.odds_positions {
                if *pm == mid {
                    yes_sum = add(yes_sum, pos.yes_shares);
                    no_sum = add(no_sum, pos.no_shares);
                }
            }
            for ((om, _), ord) in &s.odds_orders {
                if *om == mid && ord.side == crate::odds_book::OddsSide::Sell {
                    match ord.outcome {
                        crate::odds_book::OddsOutcome::Yes => {
                            yes_sum = add(yes_sum, ord.remaining_shares);
                        }
                        crate::odds_book::OddsOutcome::No => {
                            no_sum = add(no_sum, ord.remaining_shares);
                        }
                    }
                }
            }
            if yes_sum != m.open_interest
                || no_sum != m.open_interest
                || m.collateral_escrow != m.open_interest
            {
                return Err(Breach::Unruly);
            }
        }
    }
    Ok(())
}

/// Session keys: what holds of one state.
fn check_keys(s: &State) -> Result<(), Breach> {
    for (account, ring) in s.keys.iter() {
        let bad = Err(Breach::Keys(*account));
        if ring.keys.len() > s.params.keys_most as usize
            || (s.is_project_key(account) && !ring.keys.is_empty())
            || !s.accounts.contains_key(account)
        {
            return bad;
        }
        for (i, k) in ring.keys.iter().enumerate() {
            if k.key == *account
                || k.scope == 0
                || k.scope & !crate::keys::EVERY_SCOPE != 0
                || ring.keys[..i].iter().any(|other| other.key == k.key)
            {
                return bad;
            }
        }
        check_owners(s, account)?;
    }
    Ok(())
}

/// Owners: an account that has written its owners down has at least one and at most
/// `owners_most`, none twice, now and once its waiting change holds; a project key has none
/// written. An account that has written none is owned by the one it is named by, so every
/// account has an owner in every state.
fn check_owners(s: &State, account: &AccountId) -> Result<(), Breach> {
    use crate::owners::{OwnerChange, Pending};
    let Some(set) = s.owner_set(account) else {
        return Ok(());
    };
    let bad = Err(Breach::Owners(*account));
    let most = s.params.owners_most as usize;
    let distinct = |owners: &[crate::types::Owner]| {
        owners
            .iter()
            .enumerate()
            .all(|(i, o)| !owners[..i].contains(o))
    };
    let after = set.at(u64::MAX);
    if s.is_project_key(account)
        || set.owners.is_empty()
        || set.owners.len() > most
        || !distinct(&set.owners)
        || after.is_empty()
        || after.len() > most
        || !distinct(&after)
    {
        return bad;
    }
    // A waiting change is one that changes something when it holds.
    match set.pending {
        Some(Pending {
            change: OwnerChange::Add(owner),
            ..
        }) if set.owners.contains(&owner) => bad,
        Some(Pending {
            change: OwnerChange::Remove(owner),
            ..
        }) if !set.owners.contains(&owner) => bad,
        _ => Ok(()),
    }
}

/// Session keys: what holds across a block. A ring is never removed and its floor never falls; a
/// key's nonce never goes back; and a key that was not there begins at or over the floor the
/// ring had. Together these say that no nonce a key has used is ever its next again, whether
/// the key stayed, was revoked and authorised again, or expired and was pushed out.
///
/// Nothing is stated here about what a key has spent or tipped. A block may revoke a key and
/// authorise it again, which begins its counts again by its authoriser's own act, or give it new
/// terms twice, and two states cannot tell those from a breach. That bound is held where it
/// can be measured: on the account's balances, one transaction a block
/// (`tests/properties_keys.rs`).
fn check_keys_block(before: &State, after: &State) -> Result<(), Breach> {
    for (account, now) in after.keys.iter() {
        let bad = Err(Breach::Keys(*account));
        let was = before.keys.get(account);
        let floor = was.map_or(0, |ring| ring.floor);
        if now.floor < floor {
            return bad;
        }
        for k in &now.keys {
            let least = was
                .and_then(|ring| ring.get(&k.key))
                .map_or(floor, |old| old.nonce);
            if k.nonce < least {
                return bad;
            }
        }
    }
    if let Some(gone) = before.keys.keys().find(|a| !after.keys.contains_key(a)) {
        return Err(Breach::Keys(*gone));
    }
    // Owners once written down stay written, and a change of them never holds before it has
    // waited: whoever owns an account in the block after this one owned it in this one, or was
    // waiting to, and whoever stops owning it was waiting to be removed.
    for account in before.keys.keys() {
        let Some(was) = before.owner_set(account) else {
            continue;
        };
        let Some(now) = after.owner_set(account) else {
            return Err(Breach::Owners(*account));
        };
        if now.at(after.height) != was.at(after.height) {
            return Err(Breach::Owners(*account));
        }
    }
    Ok(())
}

/// The invariants that hold of a block: `before` is the state it was applied to, `after` the state
/// it left, `effects` what it reported.
pub fn check_block(before: &State, after: &State, effects: &[Effect]) -> Result<(), Breach> {
    if let [Effect::BlockRefused(why)] = effects {
        let known = matches!(
            why,
            Refusal::WrongHeight | Refusal::TimeWentBack | Refusal::UnsupportedRulesVersion
        );
        return if known && before == after {
            Ok(())
        } else {
            Err(Breach::Clock)
        };
    }
    if after.height != before.height + 1 || after.time_ms < before.time_ms || after.day < before.day
    {
        return Err(Breach::Clock);
    }
    check_state(after)?;
    check_keys_block(before, after)?;
    check_art_block(before, after, effects)?;
    let p = &after.params;

    // 1, 2, 12, 15. Nothing but the rules makes or destroys MINE or Embers: every change in what
    // exists is accounted for by an effect of the rule that made it.
    let (mut mined, mut scheduled, mut burned, mut destroyed, mut bank_trades) = (0, 0, 0, 0, 0u32);
    // What each open round's stake grew by within this block: a raise and the settlement it
    // raised toward may share a block, and the settlement's stake is the raised one.
    let mut raised: BTreeMap<u64, Amount> = BTreeMap::new();
    // Each account's casino day as the block's effects so far leave it, for the Hearth's checks:
    // `None` once a book of the account settled whose C this check cannot know (opened or
    // raised in this block).
    let mut days: BTreeMap<AccountId, Option<DayTally>> = BTreeMap::new();
    for effect in effects {
        match effect {
            Effect::Mined {
                epoch,
                miners,
                treasury,
                ..
            } => {
                let expected_treasury = if p.treasury_equal_credit { *miners } else { 0 };
                if *treasury != expected_treasury {
                    return Err(Breach::Schedule);
                }
                mined = add(mined, *miners);
                scheduled = add(scheduled, p.minute_pool(*epoch) * p.minutes as Amount);
                // No epoch credits more than the schedule's amount for that epoch.
                if *miners > p.minute_pool(*epoch) * p.minutes as Amount {
                    return Err(Breach::Schedule);
                }
            }
            Effect::FeeBurned { amount, .. } => {
                burned = add(burned, *amount);
            }
            Effect::TablePaid {
                table,
                pool,
                paid,
                burned: b,
                places,
                stakers,
                ..
            } => {
                let exact = add(add(*paid, *b), add(*places, *stakers)) == *pool;
                let seats = before
                    .tables
                    .get(table)
                    .map_or(p.max_seats as usize, |t| t.seats.len());
                let (rake, dust) = if p.fee_router_enabled {
                    let base_stakers = part(*pool, p.rake_stakers_bps);
                    let rake = *b == 0
                        && *places == part(*pool, p.rake_places_bps)
                        && *stakers >= base_stakers;
                    let dust = *stakers - base_stakers.min(*stakers);
                    (rake, dust)
                } else {
                    let rake = *places == part(*pool, p.rake_places_bps)
                        && *stakers == part(*pool, p.rake_stakers_bps)
                        && *b >= part(*pool, p.rake_burn_bps);
                    let dust = *b - part(*pool, p.rake_burn_bps).min(*b);
                    (rake, dust)
                };
                if !exact
                    || !rake
                    || dust > p.dust_per_seat * seats as Amount
                    || after.tables.contains_key(table)
                {
                    return Err(Breach::TablePayment(*table));
                }
                burned = add(burned, *b);
            }
            Effect::PotPaid {
                table,
                pool,
                pot,
                paid,
                burned: b,
                places,
                stakers,
                rake_by_seat,
            } => {
                let exact = add(add(*paid, *b), add(*places, *stakers)) == *pool;
                let seats = before
                    .tables
                    .get(table)
                    .map_or(p.max_seats as usize, |t| t.seats.len());
                let (rake, dust, expected_ledger) = if p.fee_router_enabled {
                    let base_stakers = part(*pot, p.rake_stakers_bps);
                    let rake = *b == 0
                        && *places == part(*pot, p.rake_places_bps)
                        && *stakers >= base_stakers;
                    let dust = *stakers - base_stakers.min(*stakers);
                    (rake, dust, add(*places, base_stakers))
                } else {
                    let rake = *places == part(*pot, p.rake_places_bps)
                        && *stakers == part(*pot, p.rake_stakers_bps)
                        && *b >= part(*pot, p.rake_burn_bps);
                    let dust = *b - part(*pot, p.rake_burn_bps).min(*b);
                    (
                        rake,
                        dust,
                        add(add(part(*pot, p.rake_burn_bps), *places), *stakers),
                    )
                };
                let ledger = rake_by_seat.len() == seats
                    && rake_by_seat
                        .iter()
                        .try_fold(0u128, |s, r| s.checked_add(*r))
                        == Some(expected_ledger);
                if *pot > *pool
                    || !exact
                    || !rake
                    || !ledger
                    || dust > p.dust_per_seat * seats as Amount
                    || after.tables.contains_key(table)
                {
                    return Err(Breach::TablePayment(*table));
                }
                burned = add(burned, *b);
            }
            Effect::TableReturned { table, .. } => {
                if after.tables.contains_key(table) {
                    return Err(Breach::Wall(*table));
                }
            }
            Effect::HouseSettled {
                round,
                account,
                stake,
                max_profit,
                returned,
                paid,
                queued,
                ..
            } => {
                let known = before
                    .house_rounds
                    .get(round)
                    .filter(|_| !raised.contains_key(round));
                let day = days.entry(*account).or_insert_with(|| {
                    Some(crate::hearth::tally_on(
                        before.house_days.get(account),
                        after.day,
                    ))
                });
                *day = match (day.take(), known) {
                    (Some(t), Some(r)) => Some(crate::hearth::counted(
                        t,
                        *stake,
                        *returned,
                        r.cost,
                        r.cost_frac,
                    )),
                    _ => None,
                };
                // 15. A book returns at most its stake and frozen maximum profit, and its whole
                // profit is paid or queued. Its stake is the one before the block plus what its
                // raises in the block added; its maximum profit never moves once the book opens.
                let was = before.house_rounds.get(round);
                let frozen = was.is_none_or(|r| {
                    r.max_profit == *max_profit
                        && add(r.stake, raised.get(round).copied().unwrap_or(0)) == *stake
                });
                if *returned > add(*stake, *max_profit)
                    || add(*paid, *queued) != returned.saturating_sub(*stake)
                    || after.house_rounds.contains_key(round)
                    || !frozen
                {
                    return Err(Breach::House("a book paid other than its settlement"));
                }
            }
            Effect::HouseClosed {
                earnings,
                house,
                stakers,
                holders,
                retained,
                ..
            } => {
                // 5 and 16. The split conserves exactly, and holders are inside the staker share.
                if add(*house, *stakers) != *earnings || add(*holders, *retained) > *stakers {
                    return Err(Breach::House("a close's split does not add up"));
                }
            }
            Effect::HearthTaken {
                account,
                amount,
                edge,
            } => {
                // It cancels no more EDGE than it hands back.
                if edge > amount {
                    return Err(Breach::House(
                        "a take from the Hearth cancelled more EDGE than it took",
                    ));
                }
                // A take is at most what the account's day allowed at the take: down on the day,
                // and at most min(C, loss - C) less what it had taken, with every book the block
                // settled before it counted (`days`, replayed in order). A book opened or raised
                // in this very block leaves no record to count its C from: the rule itself bounds
                // that take, and the check is skipped.
                let day = days.entry(*account).or_insert_with(|| {
                    Some(crate::hearth::tally_on(
                        before.house_days.get(account),
                        after.day,
                    ))
                });
                if let Some(t) = day {
                    if *amount > crate::hearth::due(t) {
                        return Err(Breach::House(
                            "a take from the Hearth passed the account's due",
                        ));
                    }
                    t.taken = add(t.taken, *amount);
                }
            }
            Effect::HearthShared {
                day,
                account,
                amount,
                edge,
            } => {
                // It cancels no more EDGE than it pays, the take's rule at the close.
                if edge > amount {
                    return Err(Breach::House(
                        "a share of the light left cancelled more EDGE than it paid",
                    ));
                }
                // A share of the light left is at most what the account's tally of that day
                // could take: its bad-luck loss less what the Hearth already paid it.
                let was = crate::hearth::tally_on(before.house_days.get(account), *day);
                if *amount > crate::hearth::light_cap(&was) {
                    return Err(Breach::House(
                        "a share of the light left passed the account's cap",
                    ));
                }
            }
            Effect::HouseRaised { round, amount, .. } => {
                let grown = raised.entry(*round).or_insert(0);
                *grown = add(*grown, *amount);
            }
            Effect::Jackpot { game, .. } => {
                // A pool's feed and win happen only at a game that has one; what it holds after
                // is held to its ledger by `check_pools`.
                if !after.house_pools.contains_key(game) {
                    return Err(Breach::House("a jackpot moved at a game with no pool"));
                }
            }
            Effect::HouseReturned { round, .. } => {
                // 17. A round any outcome of which exists is never returned whole.
                if after.house_rounds.contains_key(round)
                    || before.house_rounds.get(round).is_some_and(|r| r.decided)
                {
                    return Err(Breach::House("a returned round is still open"));
                }
            }
            Effect::FwdHouseSettled {
                id,
                margin,
                max_profit,
                returned,
                paid,
                queued,
                ..
            } => {
                let was = before.fwd_obligations.get(id);
                let frozen = was.is_none_or(|o| o.margin == *margin && o.max_profit == *max_profit);
                if *returned > add(*margin, *max_profit)
                    || add(*paid, *queued) != returned.saturating_sub(*margin)
                    || after.fwd_obligations.contains_key(id)
                    || !frozen
                {
                    return Err(Breach::Forward(
                        "a forward obligation paid other than its settlement",
                    ));
                }
            }
            Effect::Instructed {
                account,
                arrived,
                staked,
                swapped,
                sent,
                kept,
            } => {
                if add(add(*staked, *swapped), add(*sent, *kept)) != *arrived {
                    return Err(Breach::Instruction(*account));
                }
            }
            Effect::EmbersInstructed {
                account,
                arrived,
                swapped,
                waiting,
                kept,
            } => {
                if add(add(*swapped, *waiting), *kept) != *arrived {
                    return Err(Breach::Instruction(*account));
                }
            }
            Effect::DayPaid {
                mine_taken,
                mine_paid,
                mine_treasury,
                mine_carried,
                mine_pool,
                embers_budget,
                embers_newcomers,
                embers_invites,
                ..
            } => {
                // 11. Paid out equals taken in; the treasury's stake takes at most its cap.
                if add(
                    add(*mine_paid, *mine_treasury),
                    add(*mine_carried, *mine_pool),
                ) != *mine_taken
                    || *mine_treasury > part(*mine_taken - *mine_pool, p.treasury_cap_bps)
                {
                    return Err(Breach::DayPayment);
                }
                // 12. Newcomers and inviters never pass the day's budget, which is one part of what is unpaid.
                if add(*embers_newcomers, *embers_invites) > *embers_budget
                    || *embers_budget > before.incentives / p.incentive_days as Amount
                {
                    return Err(Breach::EmberRule);
                }
            }
            Effect::PoolPaid { excess, paid, .. } => {
                // The pool pays players no more than it held above its top, out of itself.
                if paid > excess {
                    return Err(Breach::DayPayment);
                }
            }
            Effect::BankTraded { sell, amount, .. } => {
                // 12. Once an hour (so at most once a block), and never over its stated size.
                bank_trades += 1;
                // The pool's reserves are as the last block left them when the beacon lands, so
                // the bound can be recomputed here: a share of the pool's Embers, and a share of
                // the bank's own holdings counted in Embers at the pool's price.
                let own = before.bank.embers.saturating_add(
                    crate::num::checked_mul_div(
                        before.bank.mine,
                        before.pool.embers,
                        before.pool.mine.max(1),
                    )
                    .unwrap_or(Amount::MAX),
                );
                let most = part(before.pool.embers, p.bank_busy_bps.max(p.bank_calm_bps))
                    .min(part(own, p.bank_own_busy_bps.max(p.bank_own_calm_bps)));
                if bank_trades > 1
                    || after.bank.traded_epoch <= before.bank.traded_epoch
                    || (*sell == Asset::Ember && (*amount > most || *amount > before.bank.embers))
                    || (*sell == Asset::Mine && *amount > before.bank.mine)
                {
                    return Err(Breach::EmberRule);
                }
            }
            Effect::BatchCleared {
                mine_in,
                embers_in,
                mine_out,
                embers_out,
                ..
            } => {
                // 13. A batch never pays out more than the pool holds.
                if !before.ending.done
                    && (*mine_out > add(before.pool.mine, *mine_in)
                        || *embers_out > add(before.pool.embers, *embers_in))
                {
                    return Err(Breach::Pool);
                }
            }
            Effect::LastBatch {
                embers_sold,
                mine_paid,
                embers_destroyed,
                ..
            } => {
                // 12. The last batch sells every Ember held at one price with the pool's own price
                // impact: `y * H / (x + H)` at most, which is less than the pool holds. Then no
                // Ember exists.
                let (x, y) = (before.pool.embers, before.pool.mine);
                let most =
                    crate::num::checked_mul_div(y, *embers_sold, add(x, *embers_sold).max(1));
                if most.is_none_or(|most| *mine_paid > most)
                    || (*mine_paid >= y && y > 0)
                    || !after.ending.done
                {
                    return Err(Breach::LastBatch);
                }
                destroyed = add(destroyed, *embers_destroyed);
            }
            _ => {}
        }
    }
    let s0 = &before.supply;
    let s1 = &after.supply;
    if s1.genesis != s0.genesis
        || s1.embers != s0.embers
        || s1.mined != add(s0.mined, mined)
        || s1.burned != add(s0.burned, burned)
        || s1.embers_destroyed != add(s0.embers_destroyed, destroyed)
    {
        return Err(Breach::Unruly);
    }
    if mined > scheduled {
        return Err(Breach::Schedule);
    }

    // 4. No account is removed from the state (GDD 9.3, "An account that holds little";
    // decision 52).
    if let Some(gone) = before
        .accounts
        .keys()
        .find(|id| !after.accounts.contains_key(id))
    {
        return Err(Breach::Balances(*gone));
    }

    // 16. The ladder moves only down, one power of ten at a time, and only with its effect.
    let moved = effects
        .iter()
        .filter(|e| matches!(e, Effect::LadderMoved { .. }))
        .count();
    if after.ladder.moves as usize != before.ladder.moves as usize + moved || moved > 1 {
        return Err(Breach::Ladder);
    }
    if after.params.tiers != before.params.tiers
        || after.params.first_grant != before.params.first_grant
        || after.params.daily_light != before.params.daily_light
    {
        return Err(Breach::Ladder);
    }

    // 13. The product of the pool's reserves does not fall across a block.
    if !after.ending.done
        && cmp_products(
            after.pool.embers,
            after.pool.mine,
            before.pool.embers,
            before.pool.mine,
        ) == core::cmp::Ordering::Less
    {
        return Err(Breach::Pool);
    }

    // The forward. Its pool's product does not fall across a block, except where the maker made
    // the pool again or put more into it, each of which has its effect; within a contract the
    // floor never falls; and the rewards fall only by what a day paid, until incubation ends.
    let remade = effects.iter().any(|e| {
        matches!(
            e,
            Effect::FwdStepped { .. }
                | Effect::FwdDeepened { .. }
                | Effect::FwdSettled { .. }
                | Effect::FwdListed { .. }
        )
    });
    let (f0, f1) = (&before.forward, &after.forward);
    if !remade
        && cmp_products(f1.pool_buy, f1.pool_sell, f0.pool_buy, f0.pool_sell)
            == core::cmp::Ordering::Less
    {
        return Err(Breach::Forward("the pool's product fell"));
    }
    // A position that a block changed is at its contract's set: what a step owes is paid, and
    // the set brought down, before anything else is done with a position, so shares added to
    // it are never owed a step they did not hold through. (A position no transaction has
    // touched since a step keeps the old set until one does: a step walks no account.)
    for (id, pos) in &after.positions {
        let live = pos.contract == f1.contract && f1.open;
        if live && before.positions.get(id) != Some(pos) && pos.set != f1.set {
            return Err(Breach::Forward(
                "a position was changed and left at an old set",
            ));
        }
    }
    if f1.contract < f0.contract || (f1.contract == f0.contract && f1.floor < f0.floor) {
        return Err(Breach::Forward(
            "the floor fell, or a contract's number did",
        ));
    }
    let rewarded = effects.iter().fold(0, |sum: Amount, e| match e {
        Effect::RewardsPaid {
            newcomers, invites, ..
        } => add(sum, add(*newcomers, *invites)),
        _ => sum,
    });
    let ended = !before.ending.done && after.ending.done;
    if !ended && add(after.rewards, rewarded) != before.rewards {
        return Err(Breach::Forward(
            "the rewards moved other than by a day's payment",
        ));
    }

    // 5. A table the block did not pay or return is exactly as it was.
    for (id, table) in &before.tables {
        match after.tables.get(id) {
            Some(same) if same == table => {}
            Some(_) => return Err(Breach::Wall(*id)),
            None => {
                let accounted = effects.iter().any(|e| matches!(e, Effect::TablePaid { table, .. } | Effect::TableReturned { table, .. } | Effect::PotPaid { table, .. } if table == id));
                if !accounted {
                    return Err(Breach::Wall(*id));
                }
            }
        }
    }

    // House mode. A round the block did not settle or return is exactly as it was, and the bank
    // was credited only by the loan and the held-back share of what was mined.
    for (id, round) in &before.house_rounds {
        match after.house_rounds.get(id) {
            Some(same) if same == round => {}
            // A step may mark it decided and credit C; a raise may grow its stake. Nothing else
            // of an open round ever changes, and nothing goes back.
            Some(now)
                if effects.iter().any(|e| matches!(e, Effect::HouseStepped { round, .. } | Effect::HouseRaised { round, .. } if round == id))
                    && now.account == round.account
                    && now.game == round.game
                    && now.most_stake == round.most_stake
                    && now.max_profit == round.max_profit
                    && now.opened_ms == round.opened_ms
                    && now.shared == round.shared
                    && now.long == round.long
                    && now.stake >= round.stake
                    && (now.decided || !round.decided)
                    && (now.cost, now.cost_frac) >= (round.cost, round.cost_frac) => {}
            Some(_) => return Err(Breach::House("an open round changed")),
            None => {
                let accounted = effects.iter().any(|e| matches!(e, Effect::HouseSettled { round, .. } | Effect::HouseReturned { round, .. } if round == id));
                if !accounted {
                    return Err(Breach::House("a round vanished unpaid"));
                }
            }
        }
    }
    // R never decreases, the index never falls, status is irreversible, and the queue's head
    // never goes back. Allocation grows only by explicit HouseFunded effects.
    let house_funded = effects.iter().fold(0, |sum: Amount, e| match e {
        Effect::HouseFunded { amount, .. } => add(sum, *amount),
        _ => sum,
    });
    if after.house.retained < before.house.retained
        || after.house.index < before.house.index
        || after.house.queue_head < before.house.queue_head
        || after.house.queue_tail < before.house.queue_tail
        || after.house.next_round < before.house.next_round
        || after.house.status < before.house.status
        || after.house.allocation != add(before.house.allocation, house_funded)
    {
        return Err(Breach::House(
            "retained capital, the index, status or the queue went back",
        ));
    }
    // No reset can erase a queued EDGE house claim: a claim shrinks only by explicit QueuePaid.
    for (entry, was) in &before.house_queue {
        let paid = effects.iter().fold(0, |sum: Amount, e| match e {
            Effect::HouseQueuePaid {
                entry: e_id,
                amount,
                ..
            } if e_id == entry => add(sum, *amount),
            _ => sum,
        });
        let now_owed = after.house_queue.get(entry).map_or(0, |q| q.owed);
        if add(now_owed, paid) != was.owed
            || after
                .house_queue
                .get(entry)
                .is_some_and(|q| q.account != was.account || q.round != was.round)
        {
            return Err(Breach::House("a queued claim was altered or erased unpaid"));
        }
    }
    // NDF house vault monotonicity, obligation immutability, and no-erasure of queued claims.
    let fwd_funded = effects.iter().fold(0, |sum: Amount, e| match e {
        Effect::FwdFunded { amount, .. } => add(sum, *amount),
        _ => sum,
    });
    if f1.vault_status < f0.vault_status
        || f1.queue_head < f0.queue_head
        || f1.queue_tail < f0.queue_tail
        || f1.next_obligation < f0.next_obligation
        || f1.vault_allocation != add(f0.vault_allocation, fwd_funded)
    {
        return Err(Breach::Forward(
            "forward vault counters or status went back",
        ));
    }
    for (id, was) in &before.fwd_obligations {
        match after.fwd_obligations.get(id) {
            Some(same) if same == was => {}
            Some(_) => return Err(Breach::Forward("an open forward obligation changed")),
            None => {
                let accounted = effects
                    .iter()
                    .any(|e| matches!(e, Effect::FwdHouseSettled { id: e_id, .. } if e_id == id));
                if !accounted {
                    return Err(Breach::Forward("a forward obligation vanished unsettled"));
                }
            }
        }
    }
    for (entry, was) in &before.fwd_queue {
        let paid = effects.iter().fold(0, |sum: Amount, e| match e {
            Effect::FwdQueuePaid {
                entry: e_id,
                amount,
                ..
            } if e_id == entry => add(sum, *amount),
            _ => sum,
        });
        let now_owed = after.fwd_queue.get(entry).map_or(0, |q| q.owed);
        if add(now_owed, paid) != was.owed
            || after
                .fwd_queue
                .get(entry)
                .is_some_and(|q| q.account != was.account || q.round != was.round)
        {
            return Err(Breach::Forward(
                "a queued forward claim was altered or erased unpaid",
            ));
        }
    }

    // Business pools. A ledger's monotone counters never go back; an obligation leaves only by
    // its settle or refund effect; a receipt once written is immutable; Retired is terminal.
    for (b, was) in &before.biz_pools {
        let Some(now) = after.biz_pools.get(b) else {
            return Err(Breach::Biz("a pool vanished"));
        };
        if now.index < was.index
            || now.committed < was.committed
            || now.claimed < was.claimed
            || now.issued < was.issued
            || now.queue_head < was.queue_head
            || now.queue_tail < was.queue_tail
            || now.next_obligation < was.next_obligation
            || now.next_claim < was.next_claim
            || now.closed < was.closed
            || now.allocation != was.allocation
                && !effects
                    .iter()
                    .any(|e| matches!(e, Effect::PoolFunded { business, .. } if business == b))
        {
            return Err(Breach::Biz("a pool's counters went back"));
        }
        if matches!(was.manifest.lifecycle.state, crate::biz::PoolState::Retired)
            && !matches!(now.manifest.lifecycle.state, crate::biz::PoolState::Retired)
        {
            return Err(Breach::Biz("a retired pool came back"));
        }
    }
    for ((b, n), was) in &before.biz_obligations {
        if !after.biz_obligations.contains_key(&(*b, *n)) {
            let accounted = effects.iter().any(|e| {
                matches!(e, Effect::PoolSettled { business, obligation, .. } | Effect::PoolRefunded { business, obligation, .. } if business == b && obligation == n)
            });
            if !accounted {
                return Err(Breach::Biz("an obligation vanished unsettled"));
            }
        } else if after.biz_obligations[&(*b, *n)] != *was {
            return Err(Breach::Biz("an open obligation's frozen terms changed"));
        }
    }
    for (key, was) in &before.biz_receipts {
        match after.biz_receipts.get(key) {
            Some(now) if now == was => {}
            None if after.height.saturating_sub(was.height)
                > crate::state::RECEIPT_RETENTION_BLOCKS => {}
            _ => return Err(Breach::Biz("a receipt was rewritten or pruned early")),
        }
    }
    // A match's sums only grow and its records only append while open; completed matches
    // (`attributed == charged`) are pruned with a `MatchRakeRecorded` effect (D-505).
    for (key, was) in &before.biz_matches {
        let Some(now) = after.biz_matches.get(key) else {
            let completed = effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::MatchRakeRecorded {
                        business,
                        product,
                        match_id,
                        ..
                    } if (*business, *product, *match_id) == *key
                )
            });
            if !completed {
                return Err(Breach::Biz("an open match vanished without completion"));
            }
            continue;
        };
        if now.charged != was.charged
            || now.attributed < was.attributed
            || now.fees < was.fees
            || now.records.len() < was.records.len()
            || was
                .records
                .iter()
                .enumerate()
                .any(|(i, r)| now.records.get(i) != Some(r))
        {
            return Err(Breach::Biz(
                "a match's sums went back or a record was rewritten",
            ));
        }
    }

    // 11. A lock cannot be shortened; a stake leaves only after its notice or at the end of its lock.
    let crossing = !before.ending.done && after.ending.done;
    for (id, was) in &before.stakes {
        let now = after.stakes.get(id).copied().unwrap_or_default();
        if now.staked > 0 && was.staked > 0 {
            if !after.ending.done && now.months < was.months {
                return Err(Breach::Lock(*id));
            }
            if before.ending.done && now.lock_end_day < was.lock_end_day {
                return Err(Breach::Lock(*id));
            }
        }
        if now.staked < was.staked {
            let allowed = if before.ending.done {
                after.day >= was.lock_end_day
            } else if crossing {
                was.months == 0
            } else {
                // Before the crossing a stake shrinks only into its notice.
                now.leaving >= was.staked - now.staked && now.leave_day >= after.day + p.notice_days
            };
            if !allowed {
                return Err(Breach::Lock(*id));
            }
        }
        if was.leaving > 0
            && after.day < was.leave_day
            && (now.leaving < was.leaving || now.leave_day < was.leave_day)
        {
            return Err(Breach::Lock(*id));
        }
    }

    // Spot markets (S4): without liquidity removal on an asset, `mine_reserve * token_reserve`
    // never decreases across a block, and `fees_to_holders` is monotone non-decreasing.
    for (asset, was) in &before.spot_pools {
        let Some(now) = after.spot_pools.get(asset) else {
            return Err(Breach::Spot("a spot pool vanished"));
        };
        if now.fees_to_holders < was.fees_to_holders {
            return Err(Breach::Spot("cumulative spot holder fees fell"));
        }
        let removed = effects
            .iter()
            .any(|e| matches!(e, Effect::SpotLiquidityRemoved { asset: a, .. } if a == asset));
        if !removed
            && cmp_products(
                now.mine_reserve,
                now.token_reserve,
                was.mine_reserve,
                was.token_reserve,
            ) == core::cmp::Ordering::Less
        {
            return Err(Breach::Spot("spot pool constant product k fell"));
        }
    }

    // D-495 vote-escrow locks: unlock timestamp never shortens and early withdrawal is impossible.
    for (key, was) in &before.ve_locks {
        let now = after.ve_locks.get(key).copied().unwrap_or_default();
        if now.amount > 0 && now.unlock_ms < was.unlock_ms {
            return Err(Breach::VeStaking("vote-escrow lock shortened"));
        }
        if now.amount < was.amount && (was.auto_extend || after.time_ms < was.unlock_ms) {
            return Err(Breach::VeStaking("early vote-escrow unlock"));
        }
    }
    Ok(())
}
