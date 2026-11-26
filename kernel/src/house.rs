//! House mode's money: the EDGE-1 economy of rsociety-company `products/edge` (`docs/ECONOMY.md`
//! there, sections 2, 3.1, 3.2, 3.4, 3.5, 3.10), built here at its stage 1 (GDD decision 144;
//! `docs/build/HOUSE-API.md`).
//!
//! - **Payouts are the game's.** The house layer (`chain/house`) settles every book by the
//!   standard game's payout, edge included; nothing here changes a payout. A book returns at most
//!   its stake and the maximum profit frozen when it was accepted.
//! - **Admission refuses whole books (A1 to A4).** With capacity `K = max(K_min, E)`: a book's
//!   maximum profit at most 2% of K (0.5% for a book with a bet above 100 times), a table's
//!   accepted in the hour at most 10% and the whole casino's at most 10%, a table's open at most
//!   10%, all open at most K. No bet returns more than 1,000 times its stake.
//! - **Rounds may stay open.** A book reserves its worst case at acceptance; each step credits C
//!   on what is then at risk; once an outcome exists nothing returns it whole. Books of a
//!   shared round, everyone watching one outcome, are one exposure, which the kernel works out
//!   from what each book it accepted returns on each outcome. Stage 1 has no Lundberg buffer or certificate (A5, A6):
//!   `K` has no three days of income in it and the floor is the donated floor K0.
//! - **Winners are never cut.** The stake comes back first; profit is paid from house cash, and
//!   what cash cannot pay waits in a strict first-in, first-out queue that every MINE the house
//!   takes in pays first. Nothing is split while it is not empty.
//! - **EDGE.** Each book's expected cost C, frozen at acceptance, issues `kappa x C` EDGE
//!   (`kappa = 1`) to its player when it settles, win or lose. Units finalized on day f join the
//!   eligible supply S at the close of day f + 1, before that close's split.
//! - **The daily close.** The day's earnings X (stakes won less profit won, never below zero)
//!   are split by the house's equity E against the tiers: below a third of the allocation all to
//!   the house, up to the allocation half and half, from the allocation all to the stakers; a
//!   close that crosses a tier splits piecewise, from the equity the day began with. No staker share is paid that would leave the
//!   house below its floor `K0 + R`. The staker share goes to players' eligible EDGE alone (the
//!   genesis stake, a virtual holder until a sunset, was removed from the split by the owner on
//!   2026-11-15). A close with less than `MIN_SHARING` eligible, as on the first day, keeps the
//!   staker share as retained capital R, which never leaves the house. Holders are paid through a reward index at 10^18 with an exact carry; each account settles
//!   lazily and claims what it has accrued.
//! - **Ordinary MINE, mined MINE among it.** A book stakes and pays ordinary MINE (`State::debit`).
//!   Mined MINE is ordinary MINE the moment it lands (decision 150, which supersedes grill decision
//!   G21 for mined MINE), so it is bet here at once. What G21 guarded: the bank is one pool across
//!   every account, so a kind lost into it leaves as ordinary MINE in another account's win, and two
//!   accounts betting opposite sides at a small edge could turn restricted MINE into ordinary MINE
//!   for little. With no mined kind there is nothing mined to launder. Two things stay guarded: a
//!   grant's bound MINE is never staked (it is free, and the house would turn it into ordinary
//!   MINE), and unchecked mined MINE is staked only as far as the account may have it in play,
//!   which is what it has had checked (decision 75): a void can still take back what is in the
//!   account, and what got away is owed, never more than the key earned honestly before.

use crate::effect::{Effect, Refusal, Returned};
use crate::num::{add, div_rem_wide, mul_div, mul_wide, part, sub, Amount};
use crate::params::HouseParams;
use crate::state::{EdgeAccount, Exposure, HouseBank, HouseRound, SharedRound, State};
use crate::types::{AccountId, GameId};
use crate::vault::{
    adaptive_k_min, adaptive_lp_target, bootstrap_accrual_bps_for_version, tracked_lp, update_ema,
    PapertradeState, Vault, VaultSnapshot, VaultStatus, ACCRUAL_BASE_BPS,
};

/// Rules v2 capacity floor (`1,000,000 MINE`) for adaptive zero-bankroll EDGE mode (PRRP-151).
pub const V2_HOUSE_K_MIN: Amount = 1_000_000 * crate::params::MINE;
/// Rules v2 effective A1 book limit (`5%` of K -> `>= 50,000 MINE` max profit per bet).
pub const V2_HOUSE_BOOK_BPS: u32 = 500;
/// Rules v2 effective A1 long-shot limit (`2%` of K -> `>= 20,000 MINE` max profit on `>100x` bets).
pub const V2_HOUSE_LONG_BOOK_BPS: u32 = 200;
/// Rules v2 effective A2 per-table hourly limit (`50%` of K -> `>= 500,000 MINE/hr`).
pub const V2_HOUSE_TABLE_HOUR_BPS: u32 = 5_000;
/// Rules v2 effective A2 casino-wide hourly limit (`100%` of K -> `>= 1,000,000 MINE/hr`).
pub const V2_HOUSE_CASINO_HOUR_BPS: u32 = 10_000;
/// Rules v2 effective A3 per-table open limit (`50%` of K).
pub const V2_HOUSE_TABLE_OPEN_BPS: u32 = 5_000;
/// Rules v2 effective A4 casino-wide open limit (`100%` of K).
pub const V2_HOUSE_OPEN_BPS: u32 = 10_000;
/// Rules v2 minimum pre-graduation daily fee-mint basis cap (`250 MINE`) for EDGE.
pub const V2_PRE_GRAD_DAILY_FEE_MINT_CAP: Amount = 250 * crate::params::MINE;

/// 10^18: the scale of the reward index and of every sub-unit remainder.
pub const SCALE: u128 = 1_000_000_000_000_000_000;

/// The least eligible EDGE a close pays holders through the index: 0.001 EDGE (10^15 units).
/// Below it the holders' part is retained capital, as when nothing is eligible: one unit of EDGE
/// against a large close would step the index past what it can hold and stop every later close
/// from paying. At 10^15 units, a close of all the MINE there is steps the index by under 10^31,
/// so it holds for more than 10^7 such closes.
pub const MIN_SHARING: Amount = SCALE / 1_000;

/// The first casino game's number. Casino games are numbered from here, apart from every
/// tournament game, so that a tournament's fault never suspends a casino game or the reverse:
/// `CASINO_FIRST + i` is switched on by bit `i` of `HouseBank::games` (at most 32 games).
pub const CASINO_FIRST: u32 = 100;

/// The bit of a casino game in `HouseBank::games`, if it is one.
pub fn game_bit(game: GameId) -> Option<u32> {
    game.0
        .checked_sub(CASINO_FIRST)
        .filter(|i| *i < 32)
        .map(|i| 1u32 << i)
}

/// Whether a casino game takes books now.
pub fn is_on(s: &State, game: GameId) -> bool {
    s.house.status.is_active() && game_bit(game).is_some_and(|b| s.house.games & b != 0)
}

/// Views the EDGE house bank through the shared bankruptcy-remote [`Vault`] interface.
pub fn as_vault(bank: &HouseBank) -> Vault {
    Vault {
        allocation: bank.allocation,
        backing: bank.cash,
        income: bank.won,
        paid: bank.paid,
        distributed: add(add(bank.committed, bank.burned), bank.routed),
        reserved: bank.open_profit,
        queue_debt: bank.queue_debt,
        queue_head: bank.queue_head,
        queue_tail: bank.queue_tail,
        status: bank.status,
    }
}

/// Writes a mutated [`Vault`] back into the EDGE house bank.
///
/// Only `house::close` mutates `committed` and `burned`; all [`sync_vault`] callers (`fund`,
/// `wind_down`, `retire`, `harvest`, `settle`) leave `distributed` untouched, so `committed`
/// and `burned` are never overwritten here.
fn sync_vault(bank: &mut HouseBank, v: Vault) {
    bank.allocation = v.allocation;
    bank.cash = v.backing;
    bank.won = v.income;
    bank.paid = v.paid;
    bank.open_profit = v.reserved;
    bank.queue_debt = v.queue_debt;
    bank.queue_head = v.queue_head;
    bank.queue_tail = v.queue_tail;
    bank.status = v.status;
}

/// Extracts the Papertrade Contract Set 2 auxiliary solvency state from `HouseBank`.
pub fn papertrade_state(bank: &HouseBank) -> PapertradeState {
    PapertradeState {
        side_bucket: bank.side_bucket,
        insolvent_since_ms: bank.insolvent_since_ms,
    }
}

/// Writes mutated Papertrade Contract Set 2 solvency state back into `HouseBank`.
fn sync_papertrade(bank: &mut HouseBank, pt: PapertradeState) {
    bank.side_bucket = pt.side_bucket;
    bank.insolvent_since_ms = pt.insolvent_since_ms;
}

/// Signed `tracked_lp` of the EDGE house (`(cash + side_bucket) as i128 - queue_debt as i128`).
pub fn house_tracked_lp(s: &State) -> i128 {
    tracked_lp(s.house.cash, s.house.side_bucket, s.house.queue_debt)
}

/// Effective crowd-scaled ratcheting `lp_target` of the EDGE house (`100k..=5M MINE`, V4.2 R4).
/// Returns `0` when zero-bankroll adaptive targeting is disabled (`params.house.lp_target == 0`).
pub fn effective_lp_target(s: &State) -> Amount {
    adaptive_lp_target(
        s.params.house.lp_target,
        s.house.ratcheted_lp_target,
        s.house.ema30_daily_gross_wins,
    )
}

/// Effective tier-2 threshold of the EDGE house (`effective_lp_target / 2` in adaptive mode).
pub fn effective_tier2_from(s: &State) -> Amount {
    let target = effective_lp_target(s);
    if target > 0 {
        target / 2
    } else {
        s.params.house.tier2_from
    }
}

/// Effective tier-3 threshold of the EDGE house (`effective_lp_target` in adaptive mode).
pub fn effective_tier3_from(s: &State) -> Amount {
    let target = effective_lp_target(s);
    if target > 0 {
        target
    } else {
        s.params.house.tier3_from
    }
}

/// Effective protected floor of the EDGE house (`effective_lp_target / 20` in adaptive mode).
pub fn effective_floor(s: &State) -> Amount {
    let target = effective_lp_target(s);
    if target > 0 {
        target / 20
    } else {
        s.params.house.floor
    }
}

/// Effective capacity floor `effective_k_min` of the EDGE house for a given `rules_version`.
///
/// Under `rules_version >= 2` with `p.lp_target > 0`, lifts the floor to `p.k_min.max(V2_HOUSE_K_MIN)`
/// (`>= 1,000,000 MINE`) with no 12h queue half-throttle (PRRP-151). Preserves v1 bit-for-bit when
/// `rules_version < 2`.
pub fn effective_k_min_for_version(
    p: &HouseParams,
    house: &HouseBank,
    now_ms: u64,
    rules_version: u32,
) -> Amount {
    if p.lp_target > 0 {
        if rules_version >= 2 {
            p.k_min.max(V2_HOUSE_K_MIN)
        } else {
            adaptive_k_min(
                p.k_min,
                house.ema7_daily_gross_wins,
                house.queue_debt,
                house.insolvent_since_ms,
                now_ms,
            )
        }
    } else {
        p.k_min
    }
}

/// Effective capacity `K = max(effective_k_min, equity)` for a given `rules_version`.
pub fn capacity_of_version(
    p: &HouseParams,
    house: &HouseBank,
    now_ms: u64,
    rules_version: u32,
) -> Amount {
    house
        .cash
        .saturating_sub(house.queue_debt)
        .max(effective_k_min_for_version(p, house, now_ms, rules_version))
}

/// Effective admission basis-point limits `(book, long_book, table_hour, casino_hour, table_open, open)`
/// for a given `rules_version`.
pub fn effective_admission_bps(
    p: &HouseParams,
    rules_version: u32,
) -> (u32, u32, u32, u32, u32, u32) {
    if rules_version >= 2 && p.lp_target > 0 {
        (
            p.book_bps.max(V2_HOUSE_BOOK_BPS),
            p.long_book_bps.max(V2_HOUSE_LONG_BOOK_BPS),
            p.table_hour_bps.max(V2_HOUSE_TABLE_HOUR_BPS),
            p.casino_hour_bps.max(V2_HOUSE_CASINO_HOUR_BPS),
            p.table_open_bps.max(V2_HOUSE_TABLE_OPEN_BPS),
            p.open_bps.max(V2_HOUSE_OPEN_BPS),
        )
    } else {
        (
            p.book_bps,
            p.long_book_bps,
            p.table_hour_bps,
            p.casino_hour_bps,
            p.table_open_bps,
            p.open_bps,
        )
    }
}

/// Effective crowd-scaled capacity floor `effective_k_min` of the EDGE house (V4.2 R4 / PRRP-151).
pub fn effective_k_min(s: &State) -> Amount {
    effective_k_min_for_version(&s.params.house, &s.house, s.time_ms, s.rules_version)
}

/// Current EDGE bootstrap / insolvency accrual multiplier in basis points (`10_000` = `1x` to
/// `20_000` = `2x` under v1, or `30_000`..=`40_000` = `3x`..`4x` under v2 pre-graduation;
/// strictly `10_000` = `1x` once graduated with live TWAP).
pub fn current_accrual_bps(s: &State) -> u32 {
    if crate::spot::has_live_twap(s, crate::types::SpotAsset::Edge) {
        return ACCRUAL_BASE_BPS;
    }
    bootstrap_accrual_bps_for_version(
        s.rules_version,
        house_tracked_lp(s),
        effective_lp_target(s),
        s.house.insolvent_since_ms,
        s.time_ms,
    )
}

/// Read-only bankruptcy-remote telemetry snapshot of the EDGE house.
pub fn vault_snapshot(s: &State) -> VaultSnapshot {
    as_vault(&s.house).snapshot(&s.house_queue)
}

/// The team switches a casino game on or off. Re-enabling a game is refused once the house has
/// begun winding down or retired.
pub(crate) fn switch(s: &mut State, game: GameId, on: bool) -> Result<(), Refusal> {
    let bit = game_bit(game).ok_or(Refusal::HouseShut)?;
    if on {
        if !s.house.status.is_active() {
            return Err(Refusal::HouseShut);
        }
        s.house.games |= bit;
    } else {
        s.house.games &= !bit;
    }
    Ok(())
}

/// Irreversibly enters `WindingDown` (`Active -> WindingDown`): stops all new books while open
/// rounds still settle and queued claims continue to drain in strict FIFO order.
pub(crate) fn wind_down(s: &mut State, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    let mut v = as_vault(&s.house);
    v.wind_down(Refusal::HouseShut)?;
    sync_vault(&mut s.house, v);
    fx.push(Effect::HouseWindDown);
    Ok(())
}

/// Irreversibly enters `Retired` (`WindingDown -> Retired`) once all open books have settled.
/// Allowed even when `queue_debt > 0`; queued claims stay permanently recorded and payable FIFO.
pub(crate) fn retire(s: &mut State, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    let mut v = as_vault(&s.house);
    v.retire(s.house_rounds.is_empty(), Refusal::HouseShut)?;
    sync_vault(&mut s.house, v);
    fx.push(Effect::HouseRetired);
    Ok(())
}

/// Voluntary ordinary MINE contribution into the EDGE house backing: pays queued claims in strict
/// FIFO order first, then grows free house cash. Works in `Active`, `WindingDown`, and `Retired`.
pub(crate) fn fund(
    s: &mut State,
    who: AccountId,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    s.debit(who, amount)?;
    let mut v = as_vault(&s.house);
    let mut pt = papertrade_state(&s.house);
    let now_ms = s.time_ms;
    let mut payouts = Vec::new();
    v.fund_papertrade(&mut pt, amount, &mut s.house_queue, now_ms, |entry, account, paid| {
        payouts.push((entry, account, paid));
    });
    sync_vault(&mut s.house, v);
    sync_papertrade(&mut s.house, pt);
    for (entry, account, paid) in payouts {
        s.credit_winnings(account, paid);
        fx.push(Effect::HouseQueuePaid {
            entry,
            account,
            amount: paid,
        });
    }
    fx.push(Effect::HouseFunded {
        account: who,
        amount,
    });
    Ok(())
}

/// The genesis allocation into house cash.
pub(crate) fn genesis(s: &mut State) {
    let a = s.params.house.allocation;
    s.house.cash = a;
    s.house.allocation = a;
    s.house.games = s.params.house.games;
    s.house.status = VaultStatus::Active;
}

/// House equity E: house cash less queue debt, at least zero (a negative E is in the first tier).
pub fn equity(s: &State) -> Amount {
    s.house.cash.saturating_sub(s.house.queue_debt)
}

/// Capacity K at stage 1: `max(effective_k_min, E)`.
pub fn capacity(s: &State) -> Amount {
    equity(s).max(effective_k_min(s))
}

/// The tier a given equity is in: 1, 2 or 3.
pub fn tier(s: &State, equity: Amount) -> u8 {
    if equity < effective_tier2_from(s) {
        1
    } else if equity < effective_tier3_from(s) {
        2
    } else {
        3
    }
}

fn hour_of(s: &State) -> u64 {
    hour_at(s.params.genesis_ms, s.params.house.hour_ms, s.time_ms)
}

/// The hour A2 counts in at block time `time_ms`: whole hours of the clock since genesis, keyed
/// on `HouseParams::hour_ms` (one wall-clock hour, decoupled from `Params::epoch_ms`).
pub fn hour_at(genesis_ms: u64, hour_ms: u64, time_ms: u64) -> u64 {
    time_ms.saturating_sub(genesis_ms) / hour_ms.max(1)
}

/// The most any bet may return, its stake included, as a multiple of its stake: 1,000 in v1
/// (`docs/build/CASINO-SPEC.md`, Revision 3, "Limits"). A book's maximum profit is at most
/// `TOP_RETURN - 1` times the most it may stake.
pub const TOP_RETURN: u128 = 1_000;

/// A bet whose top return is above this multiple of its stake is a long shot: its book is held
/// to A1 at `long_book_bps`, not `book_bps`.
pub const LONG_RETURN: u128 = 100;

/// The most outcomes a shared round's draw may have: what a book of one brings, one return per
/// outcome, and its round keeps summed.
pub const MOST_OUTCOMES: usize = 1_024;

/// A book as the house layer quotes it and the kernel admits it (`TxBody::HouseBet`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    /// Its number.
    pub round: u64,
    /// The game.
    pub game: GameId,
    /// Its stake now.
    pub stake: Amount,
    /// The most its stake may grow to.
    pub most_stake: Amount,
    /// Its worst case: the most profit over every path.
    pub max_profit: Amount,
    /// C credited at acceptance, whole units.
    pub cost: Amount,
    /// The rest, in 10^-18 of a unit.
    pub cost_frac: u128,
    /// Whether it holds a bet above `LONG_RETURN`.
    pub long: bool,
    /// The shared round it joins.
    pub shared: Option<u64>,
    /// For a book of a shared round, what it returns on each outcome of the draw; empty alone.
    pub returns: Vec<Amount>,
    /// What it pays its game's jackpot pool on top of its stake: exactly its pool's feed of the
    /// stake, or zero at a game with no pool (`jackpot.rs`).
    pub feed: Amount,
    /// The hand it joins (Ridge), by the number of the hand's first book.
    pub hand: Option<u64>,
}

/// What the open books of a hand other than a new one can win together, and whether any holds a
/// long shot: the hand's first book (`id`) and every book that joined it, all the account's at
/// the game. `None` if a book of the hand is another account's, another game's, or of a shared
/// round: a hand is one player's.
fn hand_exposure(s: &State, who: AccountId, game: GameId, id: u64) -> Option<(Amount, bool)> {
    let mut sum: Amount = 0;
    let mut long = false;
    for (r, x) in s.house_rounds.iter() {
        if *r != id && x.hand != Some(id) {
            continue;
        }
        if x.account != who || x.game != game || x.shared.is_some() {
            return None;
        }
        sum = sum.checked_add(x.max_profit)?;
        long |= x.long;
    }
    Some((sum, long))
}

/// The A2 counts an hour carries: what was accepted in it, or zero for an older hour.
fn in_hour(hour: u64, profit: Amount, now: u64) -> Amount {
    if hour == now {
        profit
    } else {
        0
    }
}

/// Which admission rule would refuse a book now, if any: 1 to 4. `whole` is the exposure A1
/// judges (a book's maximum profit, or its shared round's with it), `added` what it adds to
/// the open exposure and the hour's (the same, or the shared round's growth), and `long` whether
/// A1 is the long shots' 0.5%. A2 holds table by table and summed across the casino.
pub fn admission(s: &State, game: GameId, whole: Amount, added: Amount, long: bool) -> Option<u8> {
    let p = s.params.house;
    let k = capacity(s);
    let now = hour_of(s);
    let table = s.house_tables.get(&game).copied().unwrap_or_default();
    let (book_bps, long_book_bps, table_hour_bps, casino_hour_bps, table_open_bps, open_bps) =
        effective_admission_bps(&p, s.rules_version);
    let a1 = if long { long_book_bps } else { book_bps };
    if whole > part(k, a1) {
        Some(1)
    } else if add(in_hour(table.hour, table.hour_profit, now), added) > part(k, table_hour_bps)
        || add(in_hour(s.house.hour, s.house.hour_profit, now), added) > part(k, casino_hour_bps)
    {
        Some(2)
    } else if add(table.open, added) > part(k, table_open_bps) {
        Some(3)
    } else if add(s.house.open_profit, added) > part(k, open_bps) {
        Some(4)
    } else {
        None
    }
}

/// The most profit one more book at `game` could have and be admitted now: the least room under
/// A1 to A4. A read shows it, divided by a bet's profit per unit, as the largest stake.
pub fn headroom(s: &State, game: GameId, long: bool) -> Amount {
    let table = s.house_tables.get(&game).copied().unwrap_or_default();
    headroom_with_k(
        &s.params.house,
        &s.house,
        table,
        hour_of(s),
        long,
        capacity(s),
        s.rules_version,
    )
}

/// [`headroom`] from the house's leaf, a game's exposure leaf and the hour since genesis under
/// `rules_version = 1`: kept for backwards compatibility with callers that do not pass a rules
/// version. Prefer [`headroom_of_version`] when the active `rules_version` is known.
pub fn headroom_of(
    p: &HouseParams,
    house: &HouseBank,
    table: Exposure,
    hour: u64,
    long: bool,
) -> Amount {
    headroom_of_version(p, house, table, hour, long, crate::state::INITIAL_RULES_VERSION)
}

/// Version-aware [`headroom`] from the house's leaf, a game's exposure leaf, the hour since
/// genesis, and the active `rules_version`: what a light client works out from proven leaves.
pub fn headroom_of_version(
    p: &HouseParams,
    house: &HouseBank,
    table: Exposure,
    hour: u64,
    long: bool,
    rules_version: u32,
) -> Amount {
    let k = capacity_of_version(p, house, 0, rules_version);
    headroom_with_k(p, house, table, hour, long, k, rules_version)
}

fn headroom_with_k(
    p: &HouseParams,
    house: &HouseBank,
    table: Exposure,
    hour: u64,
    long: bool,
    k: Amount,
    rules_version: u32,
) -> Amount {
    let (book_bps, long_book_bps, table_hour_bps, casino_hour_bps, table_open_bps, open_bps) =
        effective_admission_bps(p, rules_version);
    let a1 = if long { long_book_bps } else { book_bps };
    part(k, a1)
        .min(part(k, table_hour_bps).saturating_sub(in_hour(table.hour, table.hour_profit, hour)))
        .min(part(k, casino_hour_bps).saturating_sub(in_hour(
            house.hour,
            house.hour_profit,
            hour,
        )))
        .min(part(k, table_open_bps).saturating_sub(table.open))
        .min(part(k, open_bps).saturating_sub(house.open_profit))
}

/// A book lands: admitted whole or refused whole, its stake locked and its worst case reserved.
pub(crate) fn bet(s: &mut State, who: AccountId, b: &Book) -> Result<(), Refusal> {
    if s.opened.tables_day == 0 {
        return Err(Refusal::TablesShut);
    }
    if !is_on(s, b.game) {
        return Err(Refusal::HouseShut);
    }
    let round = b.round;
    if round < s.house.next_round || round == u64::MAX || s.house_rounds.contains_key(&round) {
        return Err(Refusal::HouseRound);
    }
    // The project's keys play no book, and a delegated key may only buy in (invariant 9).
    if s.is_project_key(&who) || s.sessions.contains_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let p = s.params.house;
    // C is at most the stake (a book's expected cost cannot pass what it puts in), the stake
    // grows to at most its frozen most, and no bet returns more than `TOP_RETURN` times.
    let top = b.most_stake.checked_mul(TOP_RETURN - 1);
    if b.stake < p.min_stake
        || b.most_stake < b.stake
        || top.is_none_or(|t| b.max_profit > t)
        || b.cost > b.stake
        || b.cost_frac >= SCALE
        || (b.cost == b.stake && b.cost_frac > 0)
    {
        return Err(Refusal::HouseStake);
    }
    // A book alone is its own exposure; a book of a shared round grows the round's, worked out
    // here from the books this kernel accepted and this one (CASINO-GRILL finding 6).
    let hour = hour_of(s);
    let (whole, added, long, joined) = match b.shared {
        // A book that joins a hand: A1 judges it with every open book of the hand, which watch
        // the same rolls, and at 0.5% if any of them holds a long shot; it adds its own maximum
        // profit to A2 to A4.
        None if b.returns.is_empty() && b.hand.is_some() => {
            let id = b.hand.unwrap_or(round);
            let (others, long) = hand_exposure(s, who, b.game, id).ok_or(Refusal::HouseRound)?;
            let whole = others
                .checked_add(b.max_profit)
                .ok_or(Refusal::HouseStake)?;
            (whole, b.max_profit, long || b.long, None)
        }
        None if b.returns.is_empty() => (b.max_profit, b.max_profit, b.long, None),
        None => return Err(Refusal::HouseStake),
        Some(id) => {
            let most = add(b.stake, b.max_profit);
            if b.returns.is_empty()
                || b.returns.len() > MOST_OUTCOMES
                || b.returns.iter().any(|r| *r > most)
            {
                return Err(Refusal::HouseStake);
            }
            let mut sh = match s.house_shared.get(&id) {
                // A round one of whose books has settled takes no more: its sums count that
                // book, and a book joining after it must not be reserved against them.
                Some(sh)
                    if sh.game == b.game
                        && sh.returns.len() == b.returns.len()
                        && sh.settled == 0 =>
                {
                    sh.clone()
                }
                // The first book the kernel accepts opens a shared round, under its own number
                // or the number of an earlier book of its block that the kernel refused: any
                // number from the next unused round to this one, which no accepted round has
                // (each is below `next_round`) and none can take after this one. A refused first
                // book then does not leave every other book of its block without a round.
                None if s.house.next_round <= id && id <= round => SharedRound {
                    game: b.game,
                    returns: vec![0; b.returns.len()],
                    ..SharedRound::default()
                },
                _ => return Err(Refusal::HouseRound),
            };
            let was = sh.exposure;
            sh.staked = sh.staked.checked_add(b.stake).ok_or(Refusal::HouseStake)?;
            for (sum, r) in sh.returns.iter_mut().zip(&b.returns) {
                *sum = sum.checked_add(*r).ok_or(Refusal::HouseStake)?;
            }
            // The round's exposure only grows: a book that hedges the others leaves it where
            // it was.
            sh.exposure = was.max(sh.worst());
            sh.long |= b.long;
            sh.books += 1;
            let added = sh.exposure - was;
            if sh.hour != hour {
                sh.hour = hour;
                sh.hour_profit = 0;
            }
            sh.hour_profit = add(sh.hour_profit, added);
            (sh.exposure, added, sh.long, Some(sh))
        }
    };
    crate::jackpot::check_feed(s, b.game, b.stake, b.feed)?;
    if admission(s, b.game, whole, added, long).is_some() {
        return Err(Refusal::HouseLimit);
    }
    s.debit(who, add(b.stake, b.feed))?;
    let mut table = s.house_tables.get(&b.game).copied().unwrap_or_default();
    if table.hour != hour {
        table.hour = hour;
        table.hour_profit = 0;
    }
    table.hour_profit = add(table.hour_profit, added);
    table.open = add(table.open, added);
    s.house_tables.insert(b.game, table);
    if s.house.hour != hour {
        s.house.hour = hour;
        s.house.hour_profit = 0;
    }
    s.house.hour_profit = add(s.house.hour_profit, added);
    s.house.open_profit = add(s.house.open_profit, added);
    s.house.next_round = round + 1;
    if let (Some(id), Some(sh)) = (b.shared, joined) {
        s.house_shared.insert(id, sh);
    }
    let opened_ms = s.time_ms;
    s.house_rounds.insert(
        round,
        HouseRound {
            account: who,
            game: b.game,
            stake: b.stake,
            most_stake: b.most_stake,
            max_profit: b.max_profit,
            cost: b.cost,
            cost_frac: b.cost_frac,
            opened_ms,
            decided: false,
            shared: b.shared,
            long: b.long,
            feed: b.feed,
            hand: b.hand,
        },
    );
    Ok(())
}

/// A player's signed choice adds to its open round's stake, up to the round's frozen most: from
/// the round's own account, ordinary MINE, and never for a book of a shared round.
pub(crate) fn raise(
    s: &mut State,
    id: u64,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let mut round = *s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    let who = round.account;
    if round.shared.is_some() {
        return Err(Refusal::HouseRound);
    }
    if amount == 0
        || round
            .stake
            .checked_add(amount)
            .is_none_or(|t| t > round.most_stake)
    {
        return Err(Refusal::HouseStake);
    }
    s.debit(who, amount)?;
    round.stake += amount;
    s.house_rounds.insert(id, round);
    fx.push(Effect::HouseRaised {
        round: id,
        account: who,
        amount,
    });
    Ok(())
}

/// A step of an open round was drawn: from now on it is decided, and C is credited on what is
/// at risk at the next step. That may be more than the stake (a ladder's value at a high rung)
/// but never more than the round can return, its stake and its frozen maximum profit: a C past
/// that is credited at that most, never refused, because a step's outcome is public once drawn
/// and a decided round refused a step would have no way to end (CASINO-GRILL review).
pub(crate) fn step(
    s: &mut State,
    id: u64,
    cost: Amount,
    cost_frac: u128,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let mut round = *s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    if cost_frac >= SCALE {
        return Err(Refusal::HouseStake);
    }
    let most = add(round.stake, round.max_profit);
    let (cost, cost_frac) = if cost > most || (cost == most && cost_frac > 0) {
        (most, 0)
    } else {
        (cost, cost_frac)
    };
    round.decided = true;
    let frac = round.cost_frac + cost_frac;
    round.cost = add(add(round.cost, cost), frac / SCALE);
    round.cost_frac = frac % SCALE;
    s.house_rounds.insert(id, round);
    fx.push(Effect::HouseStepped {
        round: id,
        cost,
        cost_frac,
    });
    Ok(())
}

/// Takes back off the hour's A2 counts, at its table and across the casino, what a book (or a
/// whole shared round) added to them when it was accepted, if that was in the hour they count
/// now: a book that comes back whole used none of the house's chance, so it must not hold the
/// hour's limit shut (CASINO-GRILL, the money path review, finding 2). A book accepted in an
/// earlier hour counts in no hour now and gives nothing back.
fn give_hour_back(s: &mut State, game: GameId, opened_hour: u64, amount: Amount) {
    let now = hour_of(s);
    if opened_hour != now {
        return;
    }
    if let Some(mut table) = s.house_tables.get(&game).copied() {
        if table.hour == now {
            table.hour_profit = table.hour_profit.saturating_sub(amount);
            // A table with nothing open and nothing counted in the hour keeps no leaf.
            if table.open == 0 && table.hour_profit == 0 {
                s.house_tables.remove(&game);
            } else {
                s.house_tables.insert(game, table);
            }
        }
    }
    if s.house.hour == now {
        s.house.hour_profit = s.house.hour_profit.saturating_sub(amount);
    }
}

/// The A2 hour a book was accepted in.
fn opened_hour(s: &State, round: &HouseRound) -> u64 {
    hour_at(s.params.genesis_ms, s.params.house.hour_ms, round.opened_ms)
}

/// Takes a book's exposure off its table and the house: its own, or, once its shared round's
/// last book is done, the shared round's.
fn close_exposure(s: &mut State, round: &HouseRound) {
    let off = match round.shared {
        None => round.max_profit,
        Some(id) => {
            let Some(mut sh) = s.house_shared.get(&id).cloned() else {
                return;
            };
            sh.books -= 1;
            if sh.books > 0 {
                s.house_shared.insert(id, sh);
                return;
            }
            s.house_shared.remove(&id);
            sh.exposure
        }
    };
    s.house.open_profit -= off;
    let mut table = s.house_tables.get(&round.game).copied().unwrap_or_default();
    table.open -= off;
    if table == Exposure::default() {
        s.house_tables.remove(&round.game);
    } else {
        s.house_tables.insert(round.game, table);
    }
}

/// House cash grew: the queue is paid from it first, oldest entry first, the head in part if
/// need be (EDGE-1 section 3.5; delegated to [`crate::vault::Vault::harvest`]).
fn harvest(s: &mut State, fx: &mut Vec<Effect>) {
    let mut v = as_vault(&s.house);
    let mut pt = papertrade_state(&s.house);
    let now_ms = s.time_ms;
    let mut payouts = Vec::new();
    v.harvest_papertrade(&mut pt, &mut s.house_queue, now_ms, |entry, account, pay| {
        payouts.push((entry, account, pay));
    });
    sync_vault(&mut s.house, v);
    sync_papertrade(&mut s.house, pt);
    for (entry, account, pay) in payouts {
        s.credit_winnings(account, pay);
        fx.push(Effect::HouseQueuePaid {
            entry,
            account,
            amount: pay,
        });
    }
}

/// Enforces the house settlement ceiling: `returned` may never exceed `stake + max_profit`.
pub(crate) fn check_settlement_ceiling(
    stake: Amount,
    max_profit: Amount,
    returned: Amount,
) -> Result<(), Refusal> {
    let ceiling = stake.checked_add(max_profit).ok_or(Refusal::HouseStake)?;
    if returned > ceiling {
        return Err(Refusal::HouseStake);
    }
    Ok(())
}

/// The house layer decides a book: it returns `returned`, the stake included, and, at a game with
/// a jackpot pool, its feed goes into the pool with the house layer's draw for it (`jackpot.rs`).
pub(crate) fn settle(
    s: &mut State,
    id: u64,
    returned: Amount,
    jackpot: Option<crate::input::JackpotDraw>,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = *s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    check_settlement_ceiling(round.stake, round.max_profit, returned)?;
    let judged = crate::jackpot::judge(s, &round, jackpot)?;
    // A shared round's books together win at most its exposure, net of what its settled books
    // lost: the house layer settles a shared round's losing books first.
    if let Some(sid) = round.shared {
        let mut sh = s.house_shared.get(&sid).cloned().unwrap_or_default();
        if returned >= round.stake {
            sh.lost = add(sh.lost, returned - round.stake);
        } else {
            sh.won = add(sh.won, round.stake - returned);
        }
        if sh.lost > add(sh.exposure, sh.won) {
            return Err(Refusal::HouseStake);
        }
        sh.settled += 1;
        s.house_shared.insert(sid, sh);
    }
    s.house_rounds.remove(&id);
    close_exposure(s, &round);
    // A book alone that comes back at exactly its stake having been charged no C (a Come taken
    // down before it worked, odds alone) used none of the house's chance: its hour's count comes
    // back. A book that settled any other way keeps counting, as A2 is written: the hour's limit
    // is on maximum profit accepted, won or lost (the money path review, finding 2).
    if round.shared.is_none() && returned == round.stake && round.cost == 0 && round.cost_frac == 0
    {
        let hour = opened_hour(s, &round);
        give_hour_back(s, round.game, hour, round.max_profit);
    }
    let who = round.account;
    // Principal first, from the locked stake; profit from house backing or strict FIFO queue
    // (`vault::Vault::settle_stake_first_papertrade`). What a book pays is winnings, so a debt for
    // a voided hour is paid from it first (decision 68).
    let tracked_before = house_tracked_lp(s);
    let queue_debt_before = s.house.queue_debt;
    let insolvent_before = s.house.insolvent_since_ms;
    let now_ms = s.time_ms;
    let mut v = as_vault(&s.house);
    let mut pt = papertrade_state(&s.house);
    let mut queue_payouts = Vec::new();
    let settled = v.settle_stake_first_papertrade(
        &mut pt,
        who,
        id,
        round.stake,
        returned,
        &mut s.house_queue,
        now_ms,
        |entry, account, pay| queue_payouts.push((entry, account, pay)),
    );
    sync_vault(&mut s.house, v);
    sync_papertrade(&mut s.house, pt);
    s.credit_winnings(who, settled.stake_returned);
    if settled.house_won > 0 {
        s.house.day_won = add(s.house.day_won, settled.house_won);
    } else if returned > round.stake {
        s.house.day_lost = add(s.house.day_lost, returned - round.stake);
    }
    for (entry, account, pay) in queue_payouts {
        s.credit_winnings(account, pay);
        fx.push(Effect::HouseQueuePaid {
            entry,
            account,
            amount: pay,
        });
    }
    if settled.profit_paid > 0 {
        s.credit_winnings(who, settled.profit_paid);
    }
    let (paid, queued) = (settled.profit_paid, settled.profit_queued);
    let (eff_cost, eff_frac) = if s.params.house_max_edge_mint_bps > 0 {
        let cap = part(round.stake, u32::from(s.params.house_max_edge_mint_bps));
        if round.cost > cap || (round.cost == cap && round.cost_frac > 0) {
            (cap, 0)
        } else {
            (round.cost, round.cost_frac)
        }
    } else {
        (round.cost, round.cost_frac)
    };
    // V4.2 R1 + V5.1: boost ONLY capped expected cost `eff_cost` (`<= 99 bps` of stake), capped at
    // `2.0x` (`20_000 bps`) pre-graduation and strictly `1.0x` once graduated (TWAP active).
    let lp_target = effective_lp_target(s);
    let twap_active = crate::spot::has_live_twap(s, crate::types::SpotAsset::Edge);
    let boost_bps = if !twap_active
        && lp_target > 0
        && (tracked_before < lp_target as i128
            || queue_debt_before > 0
            || insolvent_before.is_some())
    {
        let tracked_for_boost = if queue_debt_before > 0 {
            tracked_before.min(-1)
        } else {
            tracked_before
        };
        bootstrap_accrual_bps_for_version(
            s.rules_version,
            tracked_for_boost,
            lp_target,
            insolvent_before,
            now_ms,
        )
    } else {
        ACCRUAL_BASE_BPS
    };
    let edge = issue(s, who, eff_cost, eff_frac, boost_bps, fx);
    crate::hearth::count(s, who, round.stake, returned, round.cost, round.cost_frac);
    let jackpot = judged.map_or(0, |j| crate::jackpot::feed(s, id, &round, j, fx));
    fx.push(Effect::HouseSettled {
        round: id,
        account: who,
        game: round.game,
        stake: round.stake,
        max_profit: round.max_profit,
        returned,
        paid,
        queued,
        edge,
        jackpot,
    });
    crate::odds_book::on_house_settled(s, id, round.game, round.stake, returned, fx);
    Ok(())
}

/// Returns a book whole, before its chance was used: the stake, and no EDGE. A book of a shared
/// round is never given back alone: every open book of its round goes back with it, or, if any
/// of them is decided, none does (CASINO-GRILL finding 10). The round's sums count every book it
/// accepted, so a round left with some of its books would be reserved against books it no
/// longer holds, and a book joining it after would be under-reserved.
pub(crate) fn give_back(
    s: &mut State,
    id: u64,
    why: Returned,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let round = s.house_rounds.get(&id).ok_or(Refusal::HouseRound)?;
    let books: Vec<u64> = match round.shared {
        None => vec![id],
        // Its books are numbered from the round's number on.
        Some(sid) => s
            .house_rounds
            .iter()
            .filter(|(n, r)| **n >= sid && r.shared == Some(sid))
            .map(|(n, _)| *n)
            .collect(),
    };
    // Once an outcome exists the round settles by its game's rule; it is never given back.
    if books.iter().any(|n| s.house_rounds[n].decided) {
        return Err(Refusal::HouseRound);
    }
    // A shared round refunds only the growth charged in its latest joining hour. Once a book
    // settled, its round used that exposure, so returning its remaining books refunds no A2.
    let refund = match round.shared {
        None => Some((round.game, opened_hour(s, round), round.max_profit)),
        Some(sid) => {
            let sh = s.house_shared.get(&sid).ok_or(Refusal::HouseRound)?;
            (sh.settled == 0).then_some((round.game, sh.hour, sh.hour_profit))
        }
    };
    for n in books {
        return_one(s, n, why, fx);
    }
    if let Some((game, opened, added)) = refund {
        give_hour_back(s, game, opened, added);
    }
    Ok(())
}

/// Returns one undecided book whole.
fn return_one(s: &mut State, id: u64, why: Returned, fx: &mut Vec<Effect>) {
    let Some(round) = s.house_rounds.remove(&id) else {
        return;
    };
    close_exposure(s, &round);
    // The stake and the feed: the pool takes a feed only from a book that settles. As a
    // returned buy-in does at a table, what comes back pays a voided hour's debt first.
    s.credit(round.account, add(round.stake, round.feed));
    s.collect_debt(round.account);
    fx.push(Effect::HouseReturned {
        round: id,
        account: round.account,
        stake: round.stake,
        why,
    });
    crate::odds_book::on_house_returned(s, id, fx);
}

/// Returns every open book of which no outcome exists across a gap, and any such book open past
/// its limit: a guard against a fault of the house layer. A round any outcome of which exists
/// is never returned: it settles by its game's rule.
///
/// It runs after the block's items: the block that carries a round's seed settles the round on
/// the outcome that seed draws, which is public from then on, so a gap before that block must
/// not return it first (CASINO-GRILL review). A book this block accepted is not returned, unless
/// it joined a shared round that is due: that round goes back whole, or not at all if any book
/// of it is decided (`give_back`; CASINO-GRILL finding 10).
pub(crate) fn sweep(s: &mut State, gap: bool, fx: &mut Vec<Effect>) {
    let max = s.params.house.round_max_ms;
    let now = s.time_ms;
    let due: Vec<(u64, Option<u64>)> = s
        .house_rounds
        .iter()
        .filter(|(_, r)| !r.decided && r.opened_ms < now && (gap || now - r.opened_ms > max))
        .map(|(id, r)| (*id, r.shared))
        .collect();
    let why = if gap { Returned::Gap } else { Returned::TooOld };
    let mut tried = std::collections::BTreeSet::new();
    for (id, shared) in due {
        // One try for each shared round: its first due book returns all of it, or none.
        if shared.is_some_and(|sid| !tried.insert(sid)) {
            continue;
        }
        let _ = give_back(s, id, why, fx);
    }
}

/// `units x delta / 10^18` as whole units and a remainder in 10^-18 of a unit.
fn accrue(units: Amount, delta: u128) -> (Amount, u128) {
    let (hi, lo) = mul_wide(units, delta);
    div_rem_wide(hi, lo, SCALE).unwrap_or((Amount::MAX, 0))
}

/// An account's EDGE brought up to date with every close since its last touch: pending units
/// whose activation close has passed join its eligible units, each collecting the index from the
/// close it was finalized at, and everything eligible collects the index since the checkpoint.
///
/// A pure function of the account's own record, the index and the closes it names: settling one
/// account reads nothing else and copies no state (the claim finding of `CASINO-GRILL.md`). Its
/// work is one step for each pending entry, and an account has at most one entry a day.
pub fn settled(a: &EdgeAccount, index: u128, closes: &crate::store::Map<u64, u128>) -> EdgeAccount {
    settled_with_cutoff(a, index, closes, u64::MAX)
}

/// Settles an account's EDGE up to `index` while activating pending tranches strictly below
/// `activated_through_day` (`house_edge_lock_days` / `house_solvent_streak_days`, Fix 7).
pub fn settled_with_cutoff(
    a: &EdgeAccount,
    index: u128,
    closes: &crate::store::Map<u64, u128>,
    activated_through_day: u64,
) -> EdgeAccount {
    let mut a = a.clone();
    // `accrue` answers `u128::MAX` when `units x delta / 10^18` has no 128-bit answer. No honest
    // close reaches it (a whole account's accrual is inside what the index committed, far below
    // 2^128), but a saturated sum must not panic here: the claim pays only what was committed.
    let add_accrual = |a: &mut EdgeAccount, (q, r): (Amount, u128)| {
        a.accrued = a.accrued.saturating_add(q);
        a.accrued_frac += r;
        if a.accrued_frac >= SCALE {
            a.accrued_frac -= SCALE;
            a.accrued = a.accrued.saturating_add(1);
        }
    };
    let since = accrue(a.eligible, index - a.checkpoint);
    add_accrual(&mut a, since);
    a.checkpoint = index;
    let mut still = Vec::new();
    for (day, units) in std::mem::take(&mut a.pending) {
        if day < activated_through_day {
            if let (Some(_), Some(at)) = (closes.get(&(day + 1)), closes.get(&day)) {
                let since = accrue(units, index - at);
                add_accrual(&mut a, since);
                a.eligible = add(a.eligible, units);
                continue;
            }
        }
        still.push((day, units));
    }
    a.pending = still;
    a
}

/// Writes an account's settled EDGE back, if it has any.
fn settle_account(s: &mut State, who: AccountId) {
    if let Some(raw) = s.house_edge.get(&who) {
        let old_days: Vec<u64> = raw.pending.iter().map(|(d, _)| *d).collect();
        let a = settled_with_cutoff(raw, s.house.index, &s.house_closes, s.house.activated_through_day);
        for d in old_days {
            if !a.pending.iter().any(|(pd, _)| *pd == d) {
                s.house_pending_accounts.remove(&(d, who));
            }
        }
        s.house_edge.insert(who, a);
    }
}

/// Issues `kappa x C` EDGE (scaled by `boost_bps` under R1, TWAP-capped under R10, and
/// MINE-basis-capped under R2) to an account for a settled book; returns the whole units issued.
fn issue(
    s: &mut State,
    who: AccountId,
    cost: Amount,
    frac: u128,
    boost_bps: u32,
    fx: &mut Vec<Effect>,
) -> Amount {
    if (cost == 0 && frac == 0) || s.params.keys.bots.contains(&who) {
        return 0;
    }
    settle_account(s, who);
    // V4 Guard B: enforce `house_edge_lock_days` (`180d`) uniformly pre- and post-graduation.
    let day = s.day.saturating_add(s.params.house_edge_lock_days);
    let mut a = s.house_edge.get(&who).cloned().unwrap_or(EdgeAccount {
        checkpoint: s.house.index,
        ..EdgeAccount::default()
    });
    if a.minted_day != s.day {
        a.minted_day = s.day;
        a.minted_today = 0;
    }
    let basis_mine = if boost_bps > ACCRUAL_BASE_BPS {
        // R1: when bootstrap boost applies, clear fractional carry and multiply capped expected cost.
        a.frac = 0;
        cost
    } else {
        a.frac += frac;
        let whole = add(cost, a.frac / SCALE);
        a.frac %= SCALE;
        whole
    };
    let mut units = if boost_bps > ACCRUAL_BASE_BPS {
        part(basis_mine, boost_bps)
    } else {
        basis_mine
    };
    let requested = units;
    // V4.2 R10: enforce `fee_mint_twap_bps / TWAP` uniformly against unboosted real expected cost
    // whenever a live seeded SpotPool establishes a positive TWAP (`twap > 0`).
    if s.params.fee_mint_twap_bps > 0 && units > 0 {
        if let Some(pool) = s.spot_pools.get(&crate::types::SpotAsset::Edge) {
            let twap = pool.twap_price_at(s.time_ms);
            if twap > 0 {
                let discounted = part(basis_mine, u32::from(s.params.fee_mint_twap_bps));
                let cap_units =
                    crate::num::checked_mul_div(discounted, crate::params::PRICE_ONE, twap)
                        .unwrap_or(0);
                units = units.min(cap_units);
            }
        }
    }
    // V4.2 R2 / PRRP-151: MINE-denominated daily basis ceiling (`daily_fee_mint_cap_per_account`,
    // floored at `V2_PRE_GRAD_DAILY_FEE_MINT_CAP` under `rules_version >= 2` when capped).
    let is_pre_grad = crate::graduation::is_in_pre_graduation(s, crate::types::SpotAsset::Edge);
    let mut eff_cap = s
        .params
        .effective_daily_fee_mint_cap_for(s.house.trailing_daily_fees, is_pre_grad, true);
    if s.rules_version >= 2 && s.params.house.lp_target > 0 && eff_cap > 0 {
        eff_cap = eff_cap.max(V2_PRE_GRAD_DAILY_FEE_MINT_CAP);
    }
    let mut basis_consumed = basis_mine;
    if eff_cap > 0 && units > 0 && basis_mine > 0 {
        let room = eff_cap.saturating_sub(a.minted_today);
        if basis_mine > room {
            basis_consumed = room;
            units = crate::num::checked_mul_div(units, room, basis_mine).unwrap_or(0);
        }
    }
    if units < requested {
        fx.push(Effect::MintClipped {
            account: who,
            drop: crate::types::SpotAsset::Edge,
            requested,
            minted: units,
        });
    }
    if units > 0 {
        a.minted_today = add(a.minted_today, basis_consumed);
        match a.pending.last_mut() {
            Some((d, u)) if *d == day => *u = add(*u, units),
            _ => a.pending.push((day, units)),
        }
        s.house_pending_accounts.insert((day, who));
        let pending = s.house_pending.get(&day).copied().unwrap_or(0);
        s.house_pending.insert(day, add(pending, units));
        s.house.issued = add(s.house.issued, units);
    }
    s.house_edge.insert(who, a);
    units
}

/// Cancels up to `amount` of an account's EDGE still pending from the chain's day now, the
/// day's and the house's counts with it, and returns what it cancelled: a take from the Hearth
/// hands back MINE the account's books were expected to cost, so the EDGE that cost earned does
/// not also stand (CASINO-GRILL, the money path review, finding 3). EDGE of earlier days, already
/// finalized or eligible, is never touched.
pub(crate) fn cancel_today(s: &mut State, who: AccountId, amount: Amount) -> Amount {
    cancel_day(s, who, s.day, amount)
}

/// Cancels up to `amount` of the EDGE an account's books of `day` earned — what it still holds
/// pending for that day first, then, when a close has already made the day's units eligible,
/// its eligible units, out of the supply the split counts — with the day's and the house's
/// counts, and returns what it cancelled. A take from the Hearth calls it for the chain's day
/// now; a close's share of the light left calls it for the day it closes, and the close runs
/// it before the holders' split so a unit it cancels never shares what that close pays
/// (CASINO-GRILL, the money path review, finding 3 — a share is the take's same hand-back made
/// by the close: the MINE came back, so the EDGE its expected cost earned does not also stand).
pub(crate) fn cancel_day(s: &mut State, who: AccountId, day: u64, amount: Amount) -> Amount {
    let Some(mut a) = s.house_edge.get(&who).cloned() else {
        return 0;
    };
    let mut left = amount;
    let lock_day = day.saturating_add(s.params.house_edge_lock_days);
    let match_day = a
        .pending
        .iter()
        .find(|(d, _)| *d == lock_day || *d == day)
        .map(|(d, _)| *d);
    if let Some(target_day) = match_day {
        if let Some(entry) = a.pending.iter_mut().find(|(d, _)| *d == target_day) {
            let cut = entry.1.min(left);
            entry.1 -= cut;
            left -= cut;
            a.pending.retain(|(_, u)| *u > 0);
            let count = s
                .house_pending
                .get(&target_day)
                .copied()
                .unwrap_or(0)
                .saturating_sub(cut);
            if count == 0 {
                s.house_pending.remove(&target_day);
            } else {
                s.house_pending.insert(target_day, count);
            }
            s.house.issued -= cut;
        }
    }
    if left > 0 {
        // A close can already have folded the day's units into eligible (a share of a past day
        // during a catch-up close): the account is brought up to date and the units are cut
        // there, from the supply the split counts and from the house's issued.
        a = settled_with_cutoff(
            &a,
            s.house.index,
            &s.house_closes,
            s.house.activated_through_day,
        );
        let cut = a.eligible.min(left);
        a.eligible -= cut;
        s.house.supply = s.house.supply.saturating_sub(cut);
        s.house.issued -= cut;
        left -= cut;
    }
    s.house_edge.insert(who, a);
    amount - left
}

/// The tiers' split of earnings `x` from equity `e`: (house, stakers), `house + stakers = x`.
/// Each row fills the house to its upper edge at its rate before the next applies.
pub fn split(s: &State, e: Amount, x: Amount) -> (Amount, Amount) {
    // (upper edge, house share numerator, denominator); the last row is unbounded.
    let rows = [
        (effective_tier2_from(s), 1u128, 1u128),
        (effective_tier3_from(s), 1, 2),
        (Amount::MAX, 0, 1),
    ];
    let (mut h, mut left) = (e, x);
    let (mut house, mut stakers) = (0, 0);
    for (hi, num, den) in rows {
        if left == 0 {
            break;
        }
        if h >= hi {
            continue;
        }
        if num == 0 {
            stakers = add(stakers, left);
            left = 0;
        } else if hi == Amount::MAX {
            let take = mul_div(left, num, den);
            house = add(house, take);
            stakers = add(stakers, left - take);
            left = 0;
        } else {
            // The earnings that fill the house to the edge at this rate, rounded up.
            let room = hi - h;
            let need = crate::num::checked_mul_div(room, den, num)
                .map(|q| q + u128::from(q * num < room * den))
                .unwrap_or(Amount::MAX);
            let take = left.min(need);
            let to_house = room.min(mul_div(take, num, den));
            house = add(house, to_house);
            stakers = add(stakers, take - to_house);
            h = add(h, to_house);
            left -= take;
        }
    }
    (house, stakers)
}

/// The closes of the days from `from` to `to - 1`, at the first block of day `to`. Only the
/// first carries the earnings since the last close; a day no block fell in earned nothing.
pub(crate) fn closes(s: &mut State, from: u64, to: u64, fx: &mut Vec<Effect>) {
    for day in from.max(s.house.closed)..to {
        close(s, day, day == from, fx);
    }
}

fn close(s: &mut State, day: u64, first: bool, fx: &mut Vec<Effect>) {
    let p = s.params.house;
    harvest(s, fx);
    let eff_floor = effective_floor(s);
    let eff_lp_target = effective_lp_target(s);
    let pre_equity = equity(s);
    // V4.2 R5: test 7-close healthy activation streak against adaptive `effective_floor` (`lp_target / 20`).
    if pre_equity >= eff_floor && s.house.queue_debt == 0 {
        s.house.solvent_streak_days = s.house.solvent_streak_days.saturating_add(1);
    } else {
        s.house.solvent_streak_days = 0;
    }
    let streak_ok = s.params.house_solvent_streak_days == 0
        || s.house.solvent_streak_days >= s.params.house_solvent_streak_days;
    // Units whose lock/streak gate passed by `day - 1` join S, before the split.
    let mut activated = false;
    if day >= 1 && streak_ok {
        let due_days = s
            .house_pending
            .keys_in_range(&0, &(day - 1), usize::MAX);
        for d in due_days {
            if let Some(units) = s.house_pending.remove(&d) {
                s.house.supply = add(s.house.supply, units);
                activated = true;
            }
        }
        s.house.activated_through_day = day;
    }
    let equity = equity(s);
    let gross_wins_today = if first { s.house.day_won } else { 0 };
    let earnings = if first {
        s.house.day_won.saturating_sub(s.house.day_lost)
    } else {
        0
    };
    s.house.day_won = 0;
    s.house.day_lost = 0;
    // The light left for this day's close is shared over the accounts whose tally of it was
    // truly against the house (`hearth.rs`) — before the split: a share cancels as much of the
    // day's EDGE as it pays, so no unit it cancels shares what this very close pays, and a day
    // the house earned nothing on still shares.
    crate::hearth::share(s, day, fx);
    let (mut house, mut stakers, mut holders, mut retained, mut step) = (earnings, 0, 0, 0, 0);
    if as_vault(&s.house).may_distribute() && earnings > 0 {
        // The tiers fill the house from the equity the day began with: `equity` already holds
        // the day's earnings, and splitting from it would count them twice and pay out house
        // capital as if the house stood in a higher tier (CASINO-GRILL review). The floor's gate
        // below judges what the house holds now.
        (house, stakers) = split(s, equity.saturating_sub(earnings), earnings);
        // The floor's gate: no staker share is paid that would leave the house below K0 + R.
        let floor = add(eff_floor, s.house.retained);
        let paid = stakers.min(equity.saturating_sub(floor));
        // The holders' part goes pro rata to players' eligible EDGE alone (the owner, 2026-11-15:
        // the genesis stake no longer shares). With less than `MIN_SHARING` eligible, none at all
        // on the first day, it stays in the house as retained capital.
        let supply = s.house.supply;
        let mut burned = 0;
        if s.params.fee_router_enabled {
            if paid > 0 {
                s.house.cash -= paid;
                s.house.routed = add(s.house.routed, paid);
                holders = paid;
                crate::fee_router::route(s, crate::types::StakeToken::Edge, paid, fx)
                    .expect("Edge is valid StakeToken");
            }
        } else if supply >= MIN_SHARING && paid > 0 {
            let burn = part(paid, s.params.fee_burn_bps);
            let to_holders = sub(paid, burn);
            if to_holders > 0 {
                // pay = to_holders x 10^18 + carry; step = pay / S; carry = pay - step x S.
                let (hi, lo) = mul_wide(to_holders, SCALE);
                let (lo, carried) = lo.overflowing_add(s.house.carry);
                let hi = hi + u128::from(carried);
                match div_rem_wide(hi, lo, supply) {
                    Some((q, r)) if s.house.index.checked_add(q).is_some() => {
                        step = q;
                        s.house.index += q;
                        s.house.carry = r;
                        s.house.cash -= add(to_holders, burn);
                        s.house.committed = add(s.house.committed, to_holders);
                        s.house.burned = add(s.house.burned, burn);
                        s.supply.burned = add(s.supply.burned, burn);
                        holders = to_holders;
                        burned = burn;
                    }
                    // An index step that would overflow keeps the cash in the house (EDGE-1 3.2).
                    _ => {}
                }
            } else if burn > 0 {
                // 100% fee burn (`fee_burn_bps == 10_000`): burn the entire distributable share.
                s.house.cash -= burn;
                s.house.burned = add(s.house.burned, burn);
                s.supply.burned = add(s.supply.burned, burn);
                burned = burn;
            }
            if burned > 0 {
                fx.push(Effect::FeeBurned {
                    source: crate::effect::FeeBurnSource::House,
                    amount: burned,
                });
            }
        }
        // What no eligible EDGE could take (or an index step that would overflow) is retained
        // capital; what the gate trimmed stays with the house as house cash.
        retained = sub(paid, add(holders, burned));
        s.house.retained = add(s.house.retained, retained);
    }
    // Papertrade Contract Set 2 excess LP sweep: once `tracked_lp > effective_lp_target` and `queue_debt == 0`,
    // 100% of surplus above `effective_lp_target` sweeps through `fee_router` (respecting `eff_floor + retained`).
    let mut swept_excess: Amount = 0;
    if s.params.fee_router_enabled && eff_lp_target > 0 && s.house.queue_debt == 0 {
        let ceiling = eff_lp_target.max(add(eff_floor, s.house.retained));
        let excess = s.house.cash.saturating_sub(ceiling);
        if excess > 0 {
            s.house.cash = sub(s.house.cash, excess);
            s.house.routed = add(s.house.routed, excess);
            swept_excess = excess;
            crate::fee_router::route(s, crate::types::StakeToken::Edge, excess, fx)
                .expect("Edge is valid StakeToken");
        }
    }
    // V4.2 R4: update 7-day and 30-day gross-win EMAs and ratchet `ratcheted_lp_target` upward only.
    if p.lp_target > 0 {
        if gross_wins_today > 0 || s.house.ema7_daily_gross_wins > 0 {
            s.house.ema7_daily_gross_wins =
                update_ema(s.house.ema7_daily_gross_wins, gross_wins_today, 7);
        }
        if gross_wins_today > 0 || s.house.ema30_daily_gross_wins > 0 {
            s.house.ema30_daily_gross_wins =
                update_ema(s.house.ema30_daily_gross_wins, gross_wins_today, 30);
        }
        s.house.ratcheted_lp_target = adaptive_lp_target(
            p.lp_target,
            s.house.ratcheted_lp_target,
            s.house.ema30_daily_gross_wins,
        );
    }
    s.house_closes.insert(day, s.house.index);
    s.house.closed = day + 1;
    // Cap `house_closes` to the latest `MAX_CLOSES_RETAINED` closes (D-505): settle any account
    // whose pending EDGE references a day about to leave the window BEFORE pruning that close.
    if day + 1 > crate::state::MAX_CLOSES_RETAINED {
        let cutoff = day + 1 - crate::state::MAX_CLOSES_RETAINED;
        let to_settle = s
            .house_pending_accounts
            .first_up_to(&(cutoff - 1, AccountId([0xff; 32])), usize::MAX);
        for (old_day, who) in to_settle {
            settle_account(s, who);
            s.house_pending_accounts.remove(&(old_day, who));
        }
        let stale = s.house_closes.keys_in_range(&0, &(cutoff - 1), usize::MAX);
        for d in stale {
            s.house_closes.remove(&d);
        }
    }
    // A close that earned nothing, activated nothing, and swept nothing changed nothing worth a record.
    if earnings == 0 && !activated && swept_excess == 0 {
        return;
    }
    fx.push(Effect::HouseClosed {
        day,
        equity,
        earnings,
        house,
        stakers,
        holders,
        retained,
        step,
        supply: s.house.supply,
    });
}

/// An account takes what the index has accrued to its EDGE, into its ordinary MINE. It costs
/// one settlement of the account's own record (`settled_with_cutoff`) and nothing else.
pub(crate) fn claim(s: &mut State, who: AccountId, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    let raw = s.house_edge.get(&who).ok_or(Refusal::ZeroAmount)?;
    let old_days: Vec<u64> = raw.pending.iter().map(|(d, _)| *d).collect();
    let mut a = settled_with_cutoff(
        raw,
        s.house.index,
        &s.house_closes,
        s.house.activated_through_day,
    );
    // What the index committed, less what was claimed, is the most any account can be paid: an
    // accrual past it (`accrue` saturating at `u128::MAX`) is reachable only through an index no
    // honest close produces, and pays what is left rather than panicking on `claimed > committed`.
    let amount = a
        .accrued
        .min(s.house.committed.saturating_sub(s.house.claimed));
    // A refused claim changes nothing, not even the account's checkpoint.
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    for d in old_days {
        if !a.pending.iter().any(|(pd, _)| *pd == d) {
            s.house_pending_accounts.remove(&(d, who));
        }
    }
    a.accrued = 0;
    a.claimed = add(a.claimed, amount);
    s.house_edge.insert(who, a);
    s.house.claimed = add(s.house.claimed, amount);
    s.credit(who, amount);
    fx.push(Effect::HouseClaimed {
        account: who,
        amount,
    });
    Ok(())
}

/// An account's EDGE as it stands now, with every activated close applied: what a read shows.
pub fn edge_of(s: &State, who: &AccountId) -> EdgeAccount {
    s.house_edge
        .get(who)
        .map(|a| {
            settled_with_cutoff(
                a,
                s.house.index,
                &s.house_closes,
                s.house.activated_through_day,
            )
        })
        .unwrap_or_default()
}

/// Settles `who` against the current reward index and locks `amount` eligible EDGE into dormant
/// spot custody (leaving active `house.supply` so idle pool inventory never dilutes active holders).
/// Pending EDGE is never touched.
pub(crate) fn lock_edge_to_spot(
    s: &mut State,
    who: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if !crate::graduation::is_transferable(s, crate::types::SpotAsset::Edge) {
        return Err(Refusal::NotAllowed);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let Some(raw) = s.house_edge.get(&who) else {
        return Err(Refusal::Insufficient);
    };
    let old_days: Vec<u64> = raw.pending.iter().map(|(d, _)| *d).collect();
    let mut a = settled_with_cutoff(
        raw,
        s.house.index,
        &s.house_closes,
        s.house.activated_through_day,
    );
    if a.eligible < amount {
        return Err(Refusal::Insufficient);
    }
    for d in old_days {
        if !a.pending.iter().any(|(pd, _)| *pd == d) {
            s.house_pending_accounts.remove(&(d, who));
        }
    }
    a.eligible -= amount;
    s.house.supply = sub(s.house.supply, amount);
    s.house_edge.insert(who, a);
    Ok(())
}

/// Settles `who` at the current reward index and returns `amount` dormant EDGE units from spot
/// custody back into `who`'s eligible balance and active `house.supply`.
pub(crate) fn unlock_edge_from_spot(s: &mut State, who: AccountId, amount: Amount) {
    if amount == 0 {
        return;
    }
    let old_days: Vec<u64> = s
        .house_edge
        .get(&who)
        .map(|raw| raw.pending.iter().map(|(d, _)| *d).collect())
        .unwrap_or_default();
    let mut a = s
        .house_edge
        .get(&who)
        .map(|raw| {
            settled_with_cutoff(
                raw,
                s.house.index,
                &s.house_closes,
                s.house.activated_through_day,
            )
        })
        .unwrap_or(EdgeAccount {
            checkpoint: s.house.index,
            ..EdgeAccount::default()
        });
    for d in old_days {
        if !a.pending.iter().any(|(pd, _)| *pd == d) {
            s.house_pending_accounts.remove(&(d, who));
        }
    }
    a.eligible = add(a.eligible, amount);
    s.house.supply = add(s.house.supply, amount);
    s.house_edge.insert(who, a);
}

/// Settles `who` against the current reward index and locks `amount` eligible EDGE into
/// vote-escrow custody (leaving active `house.supply`). Pending EDGE is never touched.
pub(crate) fn lock_edge_to_ve(
    s: &mut State,
    who: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let Some(raw) = s.house_edge.get(&who) else {
        return Err(Refusal::Insufficient);
    };
    let old_days: Vec<u64> = raw.pending.iter().map(|(d, _)| *d).collect();
    let mut a = settled_with_cutoff(
        raw,
        s.house.index,
        &s.house_closes,
        s.house.activated_through_day,
    );
    if a.eligible < amount {
        return Err(Refusal::Insufficient);
    }
    for d in old_days {
        if !a.pending.iter().any(|(pd, _)| *pd == d) {
            s.house_pending_accounts.remove(&(d, who));
        }
    }
    a.eligible -= amount;
    s.house.supply = sub(s.house.supply, amount);
    s.house_edge.insert(who, a);
    Ok(())
}

/// Settles `who` at the current reward index and returns `amount` EDGE from vote-escrow custody
/// back into `who`'s eligible balance and active `house.supply`.
pub(crate) fn unlock_edge_from_ve(s: &mut State, who: AccountId, amount: Amount) {
    unlock_edge_from_spot(s, who, amount);
}

/// Transfers `amount` eligible EDGE directly from `from` to `to` (D-496(c)).
pub(crate) fn transfer_edge(
    s: &mut State,
    from: AccountId,
    to: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if !crate::graduation::is_transferable(s, crate::types::SpotAsset::Edge) {
        return Err(Refusal::NotAllowed);
    }
    lock_edge_to_ve(s, from, amount)?;
    unlock_edge_from_spot(s, to, amount);
    Ok(())
}

/// Credits MINE swap fees from the EDGE/MINE spot pool directly to the house's daily revenue
/// (or to the D-495 50/50 fee router when active).
pub(crate) fn credit_spot_fee(s: &mut State, fee: Amount, fx: &mut Vec<Effect>) {
    if fee == 0 {
        return;
    }
    if s.params.fee_router_enabled {
        let _ = crate::fee_router::route(s, crate::types::StakeToken::Edge, fee, fx);
        return;
    }
    let now_ms = s.time_ms;
    let mut v = as_vault(&s.house);
    let mut pt = papertrade_state(&s.house);
    let mut payouts = Vec::new();
    v.credit_income_papertrade(&mut pt, fee, &mut s.house_queue, now_ms, |entry, account, pay| {
        payouts.push((entry, account, pay));
    });
    sync_vault(&mut s.house, v);
    sync_papertrade(&mut s.house, pt);
    s.house.day_won = add(s.house.day_won, fee);
    for (entry, account, pay) in payouts {
        s.credit_winnings(account, pay);
        fx.push(Effect::HouseQueuePaid {
            entry,
            account,
            amount: pay,
        });
    }
}
