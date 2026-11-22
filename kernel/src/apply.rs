//! The transition function. One block in, one state out, and nothing else: no clock but the
//! block's time, no randomness but the block's beacon, no I/O.

use crate::effect::{Effect, Refusal};
use crate::input::{BlockInputs, ChainInput, Change, Item, Signed, TableInput, Tx, TxBody};
use crate::keys::{self, Cost, Counted};
use crate::num::{add, Amount};
use crate::state::{Instructions, Notice, State};
use crate::types::{AccountId, Asset, Lobby, Owner, PlaceHolder, RuleAccount, TableId};
use crate::{day, forward, instruct, market, mining, owners, spot, staking, tables};

/// Applies one block to a state and returns the new state with what the block did.
///
/// This is the whole kernel: everything that can move MINE or Embers happens inside this call,
/// and the result depends on nothing but the two arguments. It never fails. A block with the wrong
/// height or a time before the last block's is refused whole and the state comes back unchanged;
/// an item that breaks a rule is refused alone and the rest of the block goes on.
///
/// In debug builds every invariant in `invariants` is checked on the way out, and a breach stops
/// the process.
pub fn apply(state: &State, inputs: &BlockInputs) -> (State, Vec<Effect>) {
    let mut next = state.clone();
    let effects = apply_in_place(&mut next, inputs);
    (next, effects)
}

/// `apply`, changing the state where it stands. The node uses this to avoid copying the state.
pub fn apply_in_place(s: &mut State, inputs: &BlockInputs) -> Vec<Effect> {
    #[cfg(all(debug_assertions, not(kani)))]
    let before = s.clone();
    let effects = step(s, inputs);
    #[cfg(all(debug_assertions, not(kani)))]
    if let Err(breach) = crate::invariants::check_block(&before, s, &effects) {
        panic!(
            "kernel invariant broken at height {}: {breach:?}",
            inputs.height
        );
    }
    effects
}

/// One leaf of the kernel's state: a key of one of its keyed collections, or everything that is
/// not kept by key. These are the leaves the node hashes into its state root
/// (`docs/build/NODE.md`, section 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// An account, in `State::accounts`.
    Account(AccountId),
    /// An account's mining shares of an hour not yet final, in `State::shares`.
    Share(u64, AccountId),
    /// A held buy-in, in `State::holds`.
    Hold(Lobby, AccountId),
    /// A seated table, in `State::tables`.
    Table(TableId),
    /// A delegation, in `State::sessions`.
    Session(AccountId),
    /// An account's session keys, in `State::keys`.
    Keys(AccountId),
    /// A stake, in `State::stakes`.
    Stake(AccountId),
    /// A waiting swap, in `State::waiting`.
    Waiting(AccountId),
    /// What an account played today, in `State::revenue.played_today`.
    PlayedToday(AccountId),
    /// What an account played on closed days not yet paid, in `State::revenue.played_closed`.
    PlayedClosed(AccountId),
    /// The forward on MINE's launch price and the rewards not yet paid: `State::forward` and
    /// `State::rewards`.
    Forward,
    /// An account's shares of the forward, in `State::positions`.
    Position(AccountId),
    /// A settled contract of the forward that still has positions to pay, in `State::settled`.
    Settled(u32),
    /// A queued NDF house winner, in `State::fwd_queue`.
    FwdQueue(u64),
    /// An open NDF house obligation, in `State::fwd_obligations`.
    FwdObligation(u64),
    /// The house bank, `State::house`.
    HouseBank,
    /// An open house book, in `State::house_rounds`.
    HouseRound(u64),
    /// An open shared round, in `State::house_shared`.
    HouseShared(u64),
    /// A queued winner, in `State::house_queue`.
    HouseQueue(u64),
    /// A table's open exposure, in `State::house_tables`.
    HouseTable(crate::types::GameId),
    /// An account's EDGE, in `State::house_edge`.
    HouseEdge(AccountId),
    /// EDGE pending by its finalization day, in `State::house_pending`.
    HousePending(u64),
    /// The index after a day's close, in `State::house_closes`.
    HouseClose(u64),
    /// A game's jackpot pool, in `State::house_pools`.
    HousePool(crate::types::GameId),
    /// An account's casino day, in `State::house_days`.
    HouseDay(AccountId),
    /// The Hearth, `State::hearth`.
    Hearth,
    /// A business pool's ledger and manifest, in `State::biz_pools`.
    BizPool(crate::types::BusinessId),
    /// An open obligation, in `State::biz_obligations`.
    BizObligation(crate::types::BusinessId, u64),
    /// An unfunded claim, in `State::biz_queue`.
    BizQueue(crate::types::BusinessId, u64),
    /// A funded claim, in `State::biz_claims`.
    BizClaim(crate::types::BusinessId, u64),
    /// An account's holding in a pool, in `State::biz_accounts`.
    BizAccount(crate::types::BusinessId, AccountId),
    /// Units pending eligibility, in `State::biz_pending`.
    BizPending(crate::types::BusinessId, u64),
    /// The index after a close, in `State::biz_closes`.
    BizClose(crate::types::BusinessId, u64),
    /// A product's entry, in `State::biz_products`.
    BizProduct(crate::types::BusinessId, crate::types::ProductId),
    /// A product's open worst case, in `State::biz_exposure`.
    BizExposure(crate::types::BusinessId, crate::types::ProductId),
    /// A payee's unpaid fees, in `State::biz_payables`.
    BizPayable(crate::types::BusinessId, crate::biz::PayeeRef),
    /// A receipt, in `State::biz_receipts`.
    BizReceipt(crate::biz::ReceiptKey),
    /// A product's window bucket, in `State::biz_windows`.
    BizWindow(crate::types::BusinessId, crate::types::ProductId, u64),
    /// A PERP listing's rules and aggregates, in `State::perp_markets`.
    PerpMarket(crate::types::ProductId),
    /// A PERP position's product leaf, in `State::perp_positions`.
    PerpPosition(crate::types::BusinessId, u64),
    /// A PERP position's liquidation index row, in `State::perp_open`.
    PerpOpen(crate::types::ProductId, u32, u8, crate::num::Amount, u64),
    /// A match's rake sums and records, in `State::biz_matches`.
    BizMatch(crate::types::BusinessId, crate::types::ProductId, u64),
    /// A curated ART release leaf, in `State::art_releases`.
    ArtRelease(u32),
    /// A serialized ART edition leaf, in `State::art_tokens`.
    ArtToken(u32, u32),
    /// An on-chain ART release script metadata leaf, in `State::art_release_scripts`.
    ArtReleaseScript(u32),
    /// One chunk of an on-chain ART release script bundle, in `State::art_release_script_chunks`.
    ArtReleaseScriptChunk(u32, u32),
    /// An on-chain ART dependency library leaf, in `State::art_dependencies`.
    ArtDependency(u32),
    /// One chunk of an on-chain ART dependency library, in `State::art_dep_chunks`.
    ArtDependencyChunk(u32, u32),
    /// A drop-token spot pool, in `State::spot_pools`.
    SpotPool(crate::types::SpotAsset),
    /// An account's LP shares in a spot pool, in `State::spot_lp`.
    SpotLp(crate::types::SpotAsset, AccountId),
    /// A resting limit order on a spot pool, in `State::spot_limits`.
    SpotLimit(crate::types::SpotAsset, AccountId),
    /// The rule-bound market-maker rebalancing guard, `State::mm_guard` (leaf `kG`).
    MmGuard,
    /// Everything else: the clock, the supply, the rule-bound accounts, the parameters, the
    /// latches, the pool, the bank, the day's sums, the ladder, the notices and the sets. The
    /// height is among them, so every block that is not refused whole changes this leaf.
    Globals,
}

/// `apply_in_place`, also returning the leaves the block changed: exactly the keys whose value
/// after the block is not what it was before, in order. A key that was changed and changed back,
/// or made and removed, inside the block is not among them. The node rehashes these and nothing
/// else (`docs/build/NODE.md`, section 4).
///
/// The cost is a copy of each value the block touches, at its first touch. The rules that walk a
/// whole collection (the stakes that are due at a day's start, the last batch) touch all of it.
pub fn apply_tracked(s: &mut State, inputs: &BlockInputs) -> (Vec<Effect>, Vec<Key>) {
    s.accounts.record();
    s.shares.record();
    s.holds.record();
    s.tables.record();
    s.sessions.record();
    s.keys.record();
    s.stakes.record();
    s.waiting.record();
    s.revenue.played_today.record();
    s.revenue.played_closed.record();
    s.positions.record();
    s.settled.record();
    s.fwd_queue.record();
    s.fwd_obligations.record();
    s.house_rounds.record();
    s.house_shared.record();
    s.house_queue.record();
    s.house_tables.record();
    s.house_edge.record();
    s.house_pending.record();
    s.house_closes.record();
    s.house_pools.record();
    s.house_days.record();
    s.biz_pools.record();
    s.biz_obligations.record();
    s.biz_queue.record();
    s.biz_claims.record();
    s.biz_accounts.record();
    s.biz_pending.record();
    s.biz_closes.record();
    s.biz_products.record();
    s.biz_exposure.record();
    s.biz_payables.record();
    s.biz_receipts.record();
    s.biz_windows.record();
    s.perp_markets.record();
    s.perp_positions.record();
    s.perp_open.record();
    s.biz_matches.record();
    s.art_releases.record();
    s.art_tokens.record();
    s.art_release_scripts.record();
    s.art_release_script_chunks.record();
    s.art_dependencies.record();
    s.art_dep_chunks.record();
    s.spot_pools.record();
    s.spot_lp.record();
    s.spot_limits.record();
    let house_was = s.house;
    let hearth_was = s.hearth;
    let forward_was = (s.forward.clone(), s.rewards);
    let mm_guard_was = s.mm_guard.clone();
    let effects = apply_in_place(s, inputs);
    let mut changed: Vec<Key> = Vec::new();
    changed.extend(s.accounts.changed().into_iter().map(Key::Account));
    changed.extend(
        s.shares
            .changed()
            .into_iter()
            .map(|(e, id)| Key::Share(e, id)),
    );
    changed.extend(
        s.holds
            .changed()
            .into_iter()
            .map(|(l, id)| Key::Hold(l, id)),
    );
    changed.extend(s.tables.changed().into_iter().map(Key::Table));
    changed.extend(s.sessions.changed().into_iter().map(Key::Session));
    changed.extend(s.keys.changed().into_iter().map(Key::Keys));
    changed.extend(s.stakes.changed().into_iter().map(Key::Stake));
    changed.extend(s.waiting.changed().into_iter().map(Key::Waiting));
    changed.extend(
        s.revenue
            .played_today
            .changed()
            .into_iter()
            .map(Key::PlayedToday),
    );
    changed.extend(
        s.revenue
            .played_closed
            .changed()
            .into_iter()
            .map(Key::PlayedClosed),
    );
    if forward_was != (s.forward.clone(), s.rewards) {
        changed.push(Key::Forward);
    }
    changed.extend(s.positions.changed().into_iter().map(Key::Position));
    changed.extend(s.settled.changed().into_iter().map(Key::Settled));
    changed.extend(s.fwd_queue.changed().into_iter().map(Key::FwdQueue));
    changed.extend(
        s.fwd_obligations
            .changed()
            .into_iter()
            .map(Key::FwdObligation),
    );
    if house_was != s.house {
        changed.push(Key::HouseBank);
    }
    changed.extend(s.house_rounds.changed().into_iter().map(Key::HouseRound));
    changed.extend(s.house_shared.changed().into_iter().map(Key::HouseShared));
    changed.extend(s.house_queue.changed().into_iter().map(Key::HouseQueue));
    changed.extend(s.house_tables.changed().into_iter().map(Key::HouseTable));
    changed.extend(s.house_edge.changed().into_iter().map(Key::HouseEdge));
    changed.extend(s.house_pending.changed().into_iter().map(Key::HousePending));
    changed.extend(s.house_closes.changed().into_iter().map(Key::HouseClose));
    changed.extend(s.house_pools.changed().into_iter().map(Key::HousePool));
    changed.extend(s.house_days.changed().into_iter().map(Key::HouseDay));
    if hearth_was != s.hearth {
        changed.push(Key::Hearth);
    }
    changed.extend(s.biz_pools.changed().into_iter().map(Key::BizPool));
    changed.extend(
        s.biz_obligations
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizObligation(b, n)),
    );
    changed.extend(
        s.biz_queue
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizQueue(b, n)),
    );
    changed.extend(
        s.biz_claims
            .changed()
            .into_iter()
            .map(|(b, n)| Key::BizClaim(b, n)),
    );
    changed.extend(
        s.biz_accounts
            .changed()
            .into_iter()
            .map(|(b, id)| Key::BizAccount(b, id)),
    );
    changed.extend(
        s.biz_pending
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizPending(b, p)),
    );
    changed.extend(
        s.biz_closes
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizClose(b, p)),
    );
    changed.extend(
        s.biz_products
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizProduct(b, p)),
    );
    changed.extend(
        s.biz_exposure
            .changed()
            .into_iter()
            .map(|(b, p)| Key::BizExposure(b, p)),
    );
    changed.extend(
        s.biz_payables
            .changed()
            .into_iter()
            .map(|(b, y)| Key::BizPayable(b, y)),
    );
    changed.extend(s.biz_receipts.changed().into_iter().map(Key::BizReceipt));
    changed.extend(
        s.biz_windows
            .changed()
            .into_iter()
            .map(|(b, p, w)| Key::BizWindow(b, p, w)),
    );
    changed.extend(s.perp_markets.changed().into_iter().map(Key::PerpMarket));
    changed.extend(
        s.perp_positions
            .changed()
            .into_iter()
            .map(|(b, n)| Key::PerpPosition(b, n)),
    );
    changed.extend(
        s.perp_open
            .changed()
            .into_iter()
            .map(|(m, c, sb, bound, n)| Key::PerpOpen(m, c, sb, bound, n)),
    );
    changed.extend(
        s.biz_matches
            .changed()
            .into_iter()
            .map(|(b, p, m)| Key::BizMatch(b, p, m)),
    );
    changed.extend(s.art_releases.changed().into_iter().map(Key::ArtRelease));
    changed.extend(
        s.art_tokens
            .changed()
            .into_iter()
            .map(|(r, ser)| Key::ArtToken(r, ser)),
    );
    changed.extend(
        s.art_release_scripts
            .changed()
            .into_iter()
            .map(Key::ArtReleaseScript),
    );
    changed.extend(
        s.art_release_script_chunks
            .changed()
            .into_iter()
            .map(|(r, idx)| Key::ArtReleaseScriptChunk(r, idx)),
    );
    changed.extend(
        s.art_dependencies
            .changed()
            .into_iter()
            .map(Key::ArtDependency),
    );
    changed.extend(
        s.art_dep_chunks
            .changed()
            .into_iter()
            .map(|(d, idx)| Key::ArtDependencyChunk(d, idx)),
    );
    changed.extend(s.spot_pools.changed().into_iter().map(Key::SpotPool));
    changed.extend(
        s.spot_lp
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotLp(a, id)),
    );
    changed.extend(
        s.spot_limits
            .changed()
            .into_iter()
            .map(|(a, id)| Key::SpotLimit(a, id)),
    );
    if mm_guard_was != s.mm_guard {
        changed.push(Key::MmGuard);
    }
    // A block refused whole changes nothing. Any other block moves the height.
    if !matches!(effects.as_slice(), [Effect::BlockRefused(_)]) {
        changed.push(Key::Globals);
    }
    (effects, changed)
}

/// How much of each lane a block has used.
#[derive(Default)]
struct Lanes {
    general: u32,
    play: u32,
    mining: u32,
}

/// The transition itself, without the debug check around it.
pub(crate) fn step(s: &mut State, inputs: &BlockInputs) -> Vec<Effect> {
    let mut fx = Vec::new();
    if s.height.checked_add(1) != Some(inputs.height) {
        fx.push(Effect::BlockRefused(Refusal::WrongHeight));
        return fx;
    }
    if inputs.time_ms < s.time_ms {
        fx.push(Effect::BlockRefused(Refusal::TimeWentBack));
        return fx;
    }
    // 1. The clock. The pool's reserves as the last block left them count toward the day's average
    //    price for as long as they stood.
    let elapsed = inputs.time_ms - s.time_ms;
    if !s.ending.done {
        let r = &mut s.revenue;
        r.price_mine_today = r
            .price_mine_today
            .saturating_add(s.pool.mine.saturating_mul(elapsed as Amount));
        r.price_embers_today = r
            .price_embers_today
            .saturating_add(s.pool.embers.saturating_mul(elapsed as Amount));
    }
    s.height = inputs.height;
    s.time_ms = inputs.time_ms;
    s.epoch = s.params.epoch_at(inputs.time_ms);
    let today = s.params.day_of(s.epoch);
    if today > s.day {
        let (passed, from) = (today - s.day, s.day);
        s.day = today;
        day::roll(s, passed, &mut fx);
        // House mode's daily closes (EDGE-1 section 3.2), one for each day that ended.
        crate::house::closes(s, from, today, &mut fx);
    }
    // Announced changes whose epoch has come hold from this block on (GDD 10.6).
    changes_due(s, &mut fx);
    // The business pools: what time made due lands (amendments, wind-downs), and each pool's
    // closes run on its own cadence (`biz::closes`; docs/build/BUSINESS-POOL.md).
    crate::biz::closes(s, &mut fx);
    // 2. Tables that may not stay open: all of them across a gap, and any past its limit.
    tables::sweep(s, elapsed > s.params.gap_ms, &mut fx);
    // The forward's days that closed, and in a staged launch the bank's trade.
    forward::clock(s, &inputs.seed, &mut fx);
    // 3. The end of incubation, at the announced epoch or the backstop.
    if !s.ending.done && s.epoch >= s.ending_epoch() {
        market::last_batch(s, &mut fx);
        forward::end(s, &mut fx);
    }
    // 4. The hour's beacon: the bank's trade, and the hour of the day's payment.
    if let Some(beacon) = &inputs.beacon {
        if let Err(why) = market::beacon(s, beacon, &mut fx) {
            fx.push(Effect::BeaconRefused(why));
        }
    }
    // Derive this block's ART reveal/tie-break entropy from the unbiasable chain beacon
    // (`State::last_beacon`) mixed with the consensus view draw (`BlockInputs::seed`) via BLAKE3,
    // and automatically reveal a bounded slice of committed ART editions whose `reveal_height`
    // has arrived (`AUD-03`). Because `reveal_height >= mint_height + 1`, this entropy did not
    // exist when the mint committed.
    let art_entropy = crate::art::derive_beacon_entropy(&s.last_beacon, &inputs.seed);
    crate::art::reveal_due(s, &art_entropy, &mut fx);
    // Rule-bound MM rebalancing guard (D-307): runs after the forward's clock/end/beacon and
    // BEFORE `perp::clock` so manipulative moves on SPOT or NDF pools are damped before PERP
    // liquidation boundaries are evaluated.
    crate::mm_guard::clock(s, &mut fx);
    // The PERP product's head segment (PERP-PRODUCT §7.1): after the forward's clock, its end
    // and the bank's trade — so the mark it takes is one no item of the block could move —
    // and before the block's items, so a fill prices at the head mark the clock left.
    crate::perp::clock(s, &mut fx);
    // 5. The block's items, in the block's order.
    let mut lanes = Lanes::default();
    for (i, item) in inputs.items.iter().enumerate() {
        let done = match item {
            Item::Tx(tx) => transact(
                s,
                tx,
                Signed::Account,
                tx.signer,
                &art_entropy,
                &mut lanes,
                i as u32,
                &mut fx,
            ),
            Item::Session { key, tx } => {
                transact_for(s, *key, tx, &art_entropy, &mut lanes, i as u32, &mut fx)
            }
            Item::Owner { by, home, tx } => transact(
                s,
                tx,
                Signed::Owner(*by),
                *home,
                &art_entropy,
                &mut lanes,
                i as u32,
                &mut fx,
            ),
            Item::Table(input) => table(s, input, i as u32, &mut fx),
            Item::Mining(close) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::close(s, close, &mut fx)
                }
            }
            Item::Minute(minute) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::minute(s, minute, &mut fx)
                }
            }
            Item::Check(check) => {
                if lanes.mining >= s.params.mining_lane {
                    Err(Refusal::LaneFull)
                } else {
                    lanes.mining += 1;
                    mining::check(s, check, &mut fx)
                }
            }
            // A first check is bounded by the node's lane of answers, which carries the
            // proof it comes from, and touches one account's few open hours.
            Item::FirstCheck(first) => mining::first_check(s, first, &mut fx),
            Item::Chain(input) => chain(s, input, i as u32, &mut fx),
        };
        if let Err(why) = done {
            fx.push(Effect::Refused {
                item: i as u32,
                why,
            });
        }
    }
    // The casino's rounds that may not stay open, after the items: a round whose seed this
    // block carries settles on its outcome first (`house::sweep`).
    crate::house::sweep(s, elapsed > s.params.gap_ms, &mut fx);
    // 6. The prologue's latches.
    latch(s, &mut fx);
    // 7. The closed day's payment, at its hour.
    if s.revenue.pending && s.opened.staking && s.epoch >= day::pay_epoch(s) {
        day::pay(s, &mut fx);
    }
    // 8. Every swap of the block, at one price.
    market::clear(s, &mut fx);
    // 9. Every drop-token spot swap of the block, at one price per pool.
    spot::clear(s, &mut fx);
    // 10. Every curated ART burn, mint, and secondary P2P buy of the block, cleared uniformly once
    //     per block using BLAKE3 batch-committed tie-breaks and two-phase delayed reveal (`AUD-03`).
    crate::art::clear(s, &art_entropy, &mut fx);
    fx
}

/// Opens each part of the prologue by rule, once (GDD 9.2).
fn latch(s: &mut State, fx: &mut Vec<Effect>) {
    if !s.opened.faucet && s.rule_balance(RuleAccount::Faucet) >= s.params.faucet_opens_at {
        s.opened.faucet = true;
        fx.push(Effect::Opened(1));
    }
    if s.opened.tables_day == 0 && s.rule_balance(RuleAccount::Bots) >= s.params.tables_open_at {
        s.opened.tables_day = s.day + 1;
        fx.push(Effect::Opened(2));
    }
    if !s.opened.staking
        && s.opened.tables_day > 0
        && s.day >= s.opened.tables_day - 1 + s.params.staking_after_days
    {
        s.opened.staking = true;
        fx.push(Effect::Opened(3));
    }
}

/// The most changes that may wait at once: a notice is a release of the binary, and few run together.
const MOST_NOTICES: usize = 16;

/// Announces a change of a parameter (GDD 10.6): only the parameters `Change` names can change,
/// and only after their notice, seven days for the counts of grants and the daily budgets and
/// thirty for what a staker has to price. The season's boundary is the node's to hold to: the
/// kernel knows no season.
fn announce(s: &mut State, change: Change, epoch: u64) -> Result<(), Refusal> {
    let p = &s.params;
    let (days, in_range) = match change {
        Change::FirstGrantsADay(_) | Change::DailyLightsADay(_) | Change::BotsDailyBudget(_) => {
            (p.notice_short_days, true)
        }
        // The rake is 2% with half burned, frozen: only the split of the rest can move.
        Change::RakeSplit {
            places_bps,
            stakers_bps,
        } => (
            p.notice_long_days,
            places_bps.checked_add(stakers_bps) == Some(p.rake_places_bps + p.rake_stakers_bps),
        ),
        Change::CreditKeepPpb(ppb) => (p.notice_long_days, ppb <= 1_000_000_000),
        Change::BoostExtraBps(_) => (p.notice_long_days, true),
    };
    let earliest = s.epoch.saturating_add(days.saturating_mul(p.day_epochs));
    if !in_range || epoch < earliest || s.notices.len() >= MOST_NOTICES {
        return Err(Refusal::BadNotice);
    }
    s.notices.push(Notice { change, epoch });
    Ok(())
}

/// Brings into force every announced change whose epoch has come, in the order announced.
fn changes_due(s: &mut State, fx: &mut Vec<Effect>) {
    if s.notices.iter().all(|n| n.epoch > s.epoch) {
        return;
    }
    let notices = core::mem::take(&mut s.notices);
    for notice in notices {
        if notice.epoch > s.epoch {
            s.notices.push(notice);
            continue;
        }
        let p = &mut s.params;
        match notice.change {
            Change::FirstGrantsADay(n) => p.first_grants_a_day = n,
            Change::DailyLightsADay(n) => p.daily_lights_a_day = n,
            Change::BotsDailyBudget(budget) => p.bots_daily_budget = budget,
            Change::RakeSplit {
                places_bps,
                stakers_bps,
            } => {
                p.rake_places_bps = places_bps;
                p.rake_stakers_bps = stakers_bps;
            }
            Change::CreditKeepPpb(ppb) => p.credit_keep_ppb = ppb,
            Change::BoostExtraBps(bps) => p.boost_extra_bps = bps,
        }
        fx.push(Effect::Changed(notice.change));
    }
}

/// One transaction signed by an owner of the account it acts for: the key the account is named
/// by (`Signed::Account`, whose home is the account), or an owner whose proof the node checked
/// (`Signed::Owner`, with the account that owner names by itself). The lanes and the allowances
/// stand in for fees: a transaction that passes them spends its nonce and its allowance whether
/// or not its own rule then refuses it.
///
/// A signer that is not an owner of the account changes nothing at all: anyone can name any
/// account, and the account's nonce is its owners' sequence (`owners.rs`).
#[allow(clippy::too_many_arguments)]
fn transact(
    s: &mut State,
    tx: &Tx,
    signed: Signed,
    home: AccountId,
    art_entropy: &[u8; 32],
    lanes: &mut Lanes,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    let account = s.accounts.get(&who).ok_or(Refusal::NoAccount)?;
    let by = match signed {
        Signed::Owner(owner) => owner,
        _ => Owner::Key(who.0),
    };
    if !s.owns(&who, &by, &home, s.height) {
        return Err(Refusal::NotOwner);
    }
    if account.nonce != tx.nonce || account.nonce == u64::MAX {
        return Err(Refusal::BadNonce);
    }
    let play = matches!(
        tx.body,
        TxBody::Enter { .. } | TxBody::Leave { .. } | TxBody::HouseBet { .. }
    );
    // Once the allowance the account's owners share is spent, the strongest owner's removals
    // and cancellings are paid for from a small allowance of its own (`owners::spare`).
    let mut from_spare = false;
    if play {
        if lanes.play >= s.params.play_lane {
            return Err(Refusal::LaneFull);
        }
    } else {
        if lanes.general >= s.params.general_lane {
            return Err(Refusal::LaneFull);
        }
        let used = if account.lane.general_epoch == s.epoch {
            account.lane.general
        } else {
            0
        };
        if used >= s.allowance_of(&who) {
            if !owners::spare(s, &who, &by, &tx.body) {
                return Err(Refusal::AllowanceSpent);
            }
            from_spare = true;
        }
    }
    let epoch = s.epoch;
    let account = s.account(who);
    account.nonce += 1;
    if play {
        lanes.play += 1;
    } else if from_spare {
        lanes.general += 1;
        owners::spend_spare(s, who);
    } else {
        lanes.general += 1;
        if account.lane.general_epoch != epoch {
            account.lane.general_epoch = epoch;
            account.lane.general = 0;
        }
        account.lane.general += 1;
    }
    // A change that waited and whose height has come is written down before anything is asked.
    owners::settle(s, who);
    if matches!(by, Owner::Passkey(_)) && !owners::may_prompt(s, &who, &tx.body) {
        return Err(Refusal::NeedsKey);
    }
    carry_out(s, tx, signed, art_entropy, item, fx)
}

/// One transaction signed by a session key of the account it acts for (`keys.rs`).
///
/// A key the account does not have, or one that has expired, changes nothing at all. Past the
/// key's own nonce, its nonce and one of the account's allowance are spent whether or not the
/// transaction is then refused. The account's nonce is never touched, so a session key cannot
/// race what an owner sends; the allowance is one count for the account's owners and all its
/// keys, and the strongest owner's spare allowance pays for a revocation once it is spent
/// (`owners::spare`).
fn transact_for(
    s: &mut State,
    key: AccountId,
    tx: &Tx,
    art_entropy: &[u8; 32],
    lanes: &mut Lanes,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    if !s.accounts.contains_key(&who) {
        return Err(Refusal::NoAccount);
    }
    // A grant that waited for this key and whose height has come is written into the ring by
    // the key's first transaction.
    let due = s
        .keys
        .get(&who)
        .and_then(|ring| ring.due_grant(s.height))
        .is_some_and(|grant| grant.key == key);
    if due {
        owners::settle(s, who);
    }
    let live = s
        .keys
        .get(&who)
        .and_then(|ring| ring.get(&key))
        .copied()
        .ok_or(Refusal::NoSuchKey)?;
    if s.height > live.expires {
        return Err(Refusal::KeyExpired);
    }
    if live.nonce != tx.nonce || live.nonce == u64::MAX {
        return Err(Refusal::BadNonce);
    }
    let play = matches!(
        tx.body,
        TxBody::Enter { .. } | TxBody::Leave { .. } | TxBody::HouseBet { .. }
    );
    if play {
        if lanes.play >= s.params.play_lane {
            return Err(Refusal::LaneFull);
        }
    } else {
        if lanes.general >= s.params.general_lane {
            return Err(Refusal::LaneFull);
        }
        // The allowance is the account's, one count for its owners and every session key
        // together: what MINE at stake buys, it buys once.
        let used = s
            .accounts
            .get(&who)
            .filter(|account| account.lane.general_epoch == s.epoch)
            .map_or(0, |account| account.lane.general);
        if used >= s.allowance_of(&who) {
            return Err(Refusal::AllowanceSpent);
        }
    }
    let (epoch, day) = (s.epoch, s.key_day());
    if !play {
        let account = s.account(who);
        if account.lane.general_epoch != epoch {
            account.lane.general_epoch = epoch;
            account.lane.general = 0;
        }
        account.lane.general += 1;
    }
    let scope = live.scope;
    // The key's nonce, its own count of what it sent this epoch and its day move here; what it
    // spends and tips is counted by `count_key`, the one other place a session key's record
    // changes outside `keys::authorise` and `keys::revoke`.
    {
        let live = session_key(s, who, key)?;
        live.nonce += 1;
        if play {
            lanes.play += 1;
        } else {
            lanes.general += 1;
            if live.general_epoch != epoch {
                live.general_epoch = epoch;
                live.general = 0;
            }
            live.general += 1;
        }
        if live.day != day {
            live.day = day;
            live.spent = 0;
            live.tipped = 0;
        }
    }
    let (needs, cost) = keys::price(s, &tx.body)?;
    if scope & needs != needs {
        return Err(Refusal::OutOfScope);
    }
    check_key(s, who, key, cost)?;
    carry_out(s, tx, Signed::Session(key), art_entropy, item, fx)?;
    // Counted only once the transaction's own rule has carried it out: a refusal moved nothing.
    count_key(s, who, key, cost)
}

/// Whether what `cost` counts fits the session key's day as it stands now: its own limit or tip
/// allowance, and, for a key a passkey granted at once, the account's count of every such key
/// against what one prompt may grant (`keys::Prompted`). A day that has turned counts from
/// nothing.
fn check_key(s: &State, who: AccountId, key: AccountId, cost: Cost) -> Result<(), Refusal> {
    let day = s.key_day();
    let live = s
        .keys
        .get(&who)
        .and_then(|ring| ring.get(&key))
        .ok_or(Refusal::NoSuchKey)?;
    let (spent, tipped) = if live.day == day {
        (live.spent, live.tipped)
    } else {
        (0, 0)
    };
    let amount = cost.amount;
    let (all_spent, all_tipped) = match s.keys.get(&who).map(|ring| ring.prompted) {
        Some(all) if all.day == day => (all.spent, all.tipped),
        _ => (0, 0),
    };
    let (most_spent, most_tipped) = if live.prompted {
        s.prompt_ceilings()
    } else {
        (Amount::MAX, Amount::MAX)
    };
    match cost.kind {
        Counted::Free => {}
        Counted::Spend => {
            if spent.checked_add(amount).is_none_or(|all| all > live.limit)
                || all_spent
                    .checked_add(amount)
                    .is_none_or(|all| all > most_spent)
            {
                return Err(Refusal::OverLimit);
            }
        }
        Counted::Tip => {
            if tipped.checked_add(amount).is_none_or(|all| all > live.tips)
                || all_tipped
                    .checked_add(amount)
                    .is_none_or(|all| all > most_tipped)
            {
                return Err(Refusal::OverTips);
            }
        }
    }
    Ok(())
}

/// Counts `cost` in the session key's day, and in the account's count of keys a passkey
/// granted at once, after [`check_key`] passed and the spend was carried out.
fn count_key(s: &mut State, who: AccountId, key: AccountId, cost: Cost) -> Result<(), Refusal> {
    let day = s.key_day();
    let amount = cost.amount;
    let live = session_key(s, who, key)?;
    if live.day != day {
        live.day = day;
        live.spent = 0;
        live.tipped = 0;
    }
    match cost.kind {
        Counted::Free => {}
        Counted::Spend => live.spent = add(live.spent, amount),
        Counted::Tip => live.tipped = add(live.tipped, amount),
    }
    let prompted = live.prompted;
    if prompted && cost.kind != Counted::Free {
        if let Some(ring) = s.keys.get_mut(&who) {
            let all = &mut ring.prompted;
            if all.day != day {
                *all = keys::Prompted {
                    day,
                    spent: 0,
                    tipped: 0,
                };
            }
            match cost.kind {
                Counted::Free => {}
                Counted::Spend => all.spent = add(all.spent, amount),
                Counted::Tip => all.tipped = add(all.tipped, amount),
            }
        }
    }
    Ok(())
}

/// A raise of an open house round (a double, an ODDS), locked from the round's own account. One
/// a session key sent is new risk the account takes on now, so it counts against that key's day
/// and terms as they stand at the raise, as a book's stake did at acceptance (the chain digest's
/// finding 1): a book opened on an earlier day, or under terms since lowered, carries no room
/// forward. The account's own signature counts against no key.
fn raise(
    s: &mut State,
    round: u64,
    amount: Amount,
    key: Option<AccountId>,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(key) = key else {
        return crate::house::raise(s, round, amount, fx);
    };
    let who = s
        .house_rounds
        .get(&round)
        .ok_or(Refusal::HouseRound)?
        .account;
    let cost = Cost::spend(amount);
    check_key(s, who, key, cost)?;
    crate::house::raise(s, round, amount, fx)?;
    count_key(s, who, key, cost)
}

/// The record of a session key that is known to be in its account's ring.
fn session_key(
    s: &mut State,
    account: AccountId,
    key: AccountId,
) -> Result<&mut keys::SessionKey, Refusal> {
    s.keys
        .get_mut(&account)
        .and_then(|ring| ring.keys.iter_mut().find(|k| k.key == key))
        .ok_or(Refusal::NoSuchKey)
}

/// A transaction's own rule, for the account it acts for.
fn carry_out(
    s: &mut State,
    tx: &Tx,
    signed: Signed,
    art_entropy: &[u8; 32],
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let who = tx.signer;
    match &tx.body {
        TxBody::Transfer {
            to,
            asset,
            amount,
            tag: _,
        } => transfer(s, who, *to, *asset, *amount),
        TxBody::Invite { to, amount } => invite(s, who, *to, *amount),
        TxBody::FaucetGrant { to, daily } => grant(s, who, *to, *daily),
        TxBody::Enter { lobby } => tables::enter(s, who, *lobby),
        TxBody::Leave { lobby } => tables::leave(s, who, *lobby),
        TxBody::HouseBet {
            round,
            game,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            shared,
            returns,
            feed,
            hand,
        } => crate::house::bet(
            s,
            who,
            &crate::house::Book {
                round: *round,
                game: *game,
                stake: *stake,
                most_stake: *most_stake,
                max_profit: *max_profit,
                cost: *cost,
                cost_frac: *cost_frac,
                long: *long,
                shared: *shared,
                returns: returns.clone(),
                feed: *feed,
                hand: *hand,
            },
        ),
        TxBody::HouseClaim => crate::house::claim(s, who, fx),
        TxBody::HouseFund { amount } => crate::house::fund(s, who, *amount, fx),
        TxBody::HearthGive { amount } => crate::hearth::give(s, who, *amount, fx),
        TxBody::HearthTake => crate::hearth::take(s, who, fx),
        TxBody::HearthLeave { amount } => crate::hearth::leave(s, who, *amount, fx),
        TxBody::Delegate {
            key,
            budget,
            expires_epoch,
            agent_bps,
        } => tables::delegate(s, who, *key, *budget, *expires_epoch, *agent_bps),
        TxBody::Revoke { key } => tables::revoke(s, who, *key),
        TxBody::Stake { amount, months } => staking::stake(s, who, *amount, *months),
        TxBody::Unstake { amount } => staking::unstake(s, who, *amount),
        TxBody::ChooseTerm { months } => staking::choose_term(s, who, *months),
        TxBody::ExtendLock { months } => staking::extend(s, who, *months),
        TxBody::Swap {
            sell,
            amount,
            min_out,
        } => market::swap(s, who, *sell, *amount, *min_out),
        TxBody::SetWaiting {
            sell,
            amount,
            min_out,
            then_stake,
        } => market::set_waiting(s, who, *sell, *amount, *min_out, *then_stake),
        TxBody::CancelWaiting => market::cancel_waiting(s, who),
        TxBody::FwdOpen { side, mine, least } => forward::trade(s, who, *side, *mine, *least, fx),
        TxBody::FwdClose {
            side,
            shares,
            least,
        } => forward::close_shares(s, who, *side, *shares, *least, fx),
        TxBody::FwdClaim => forward::claim(s, who, fx),
        TxBody::FwdPayOut { account } => forward::claim(s, *account, fx),
        TxBody::FwdFund { amount } => forward::fund(s, who, *amount, fx),
        TxBody::FwdHouseOpen {
            id,
            side,
            margin,
            max_profit,
        } => forward::house_open(s, who, *id, *side, *margin, *max_profit),
        TxBody::Instruct(i) => instruct::set(s, who, *i),
        TxBody::Authorise { by, grant } => keys::authorise(s, who, signed, *by, grant),
        TxBody::RevokeKey { by, key } => keys::revoke(s, who, signed, *by, *key),
        // A session key never reaches these: `keys::price` refuses it first.
        TxBody::AddOwner { owner } => owners::add(s, who, owner_of(who, signed)?, *owner),
        TxBody::RemoveOwner { owner } => owners::remove(s, who, owner_of(who, signed)?, *owner),
        TxBody::CancelOwnerChange => owners::cancel(s, who, owner_of(who, signed)?),
        TxBody::AuthoriseLater { grant } => owners::later(s, who, owner_of(who, signed)?, grant),
        TxBody::PoolClaim { business } => crate::biz::claim(s, *business, who, fx),
        TxBody::PoolCollect { business, claim } => {
            crate::biz::collect(s, *business, who, *claim, fx)
        }
        TxBody::PoolFund { business, amount } => crate::biz::fund(s, *business, who, *amount, fx),
        // The PERP product's user verbs (PERP-PRODUCT §4.2): the verb's own gates run before
        // any pool call, so a refusal leaves every leaf as it stood.
        TxBody::Perp { call } => crate::perp::tx(s, who, call, item, fx),
        TxBody::PoolPayPayable { business, payee } => {
            crate::biz::pay_payable(s, *business, *payee, fx)
        }
        TxBody::ArtMint {
            release,
            count,
            max_cost,
        } => crate::art::mint(s, who, *release, *count, *max_cost),
        TxBody::ArtBurn {
            release,
            serial,
            min_proceeds,
        } => crate::art::burn(s, who, *release, *serial, *min_proceeds),
        TxBody::ArtTransfer {
            release,
            serial,
            to,
        } => crate::art::transfer(s, who, *release, *serial, *to, fx),
        TxBody::ArtList {
            release,
            serial,
            ask,
        } => crate::art::list(s, who, *release, *serial, *ask, fx),
        TxBody::ArtUnlist { release, serial } => crate::art::unlist(s, who, *release, *serial, fx),
        TxBody::ArtBuy {
            release,
            serial,
            max_price,
        } => crate::art::buy(s, who, *release, *serial, *max_price),
        TxBody::SpotAddLiquidity {
            asset,
            mine_amount,
            token_amount,
            min_lp,
        } => spot::add_liquidity(s, who, *asset, *mine_amount, *token_amount, *min_lp, fx),
        TxBody::SpotRemoveLiquidity {
            asset,
            lp_shares,
            min_mine,
            min_token,
        } => spot::remove_liquidity(s, who, *asset, *lp_shares, *min_mine, *min_token, fx),
        TxBody::SpotSwap {
            asset,
            side,
            amount,
            min_out,
        } => spot::swap(s, who, *asset, *side, *amount, *min_out),
        TxBody::SpotSetLimit {
            asset,
            side,
            amount,
            min_out,
        } => spot::set_limit(s, who, *asset, *side, *amount, *min_out),
        TxBody::SpotCancelLimit { asset } => spot::cancel_limit(s, who, *asset),
        TxBody::ArtReveal { release, serial } => {
            crate::art::reveal(s, who, *release, *serial, art_entropy, fx)
        }
    }
}

/// The owner a transaction was signed by, for what only an owner may ask.
fn owner_of(who: AccountId, signed: Signed) -> Result<Owner, Refusal> {
    match signed {
        Signed::Account => Ok(Owner::Key(who.0)),
        Signed::Owner(owner) => Ok(owner),
        Signed::Session(_) => Err(Refusal::NotOwner),
    }
}

/// A transfer moves exactly what it names, and no account spends what it does not hold (invariant 4).
fn transfer(
    s: &mut State,
    from: AccountId,
    to: AccountId,
    asset: Asset,
    amount: Amount,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if from == to {
        return Err(Refusal::SelfTransfer);
    }
    // The project's service keys hold no money of their own and take none.
    if s.is_service_key(&from) || s.is_service_key(&to) {
        return Err(Refusal::NotAllowed);
    }
    match asset {
        Asset::Mine => {
            if !s.accounts.contains_key(&to) && amount < s.params.min_new_account {
                return Err(Refusal::NewAccountTooSmall);
            }
            s.debit(from, amount)?;
            s.credit(to, amount);
        }
        Asset::Ember => {
            if s.ember_ended() {
                return Err(Refusal::EmberEnded);
            }
            if s.is_barred(&from) || s.is_barred(&to) {
                return Err(Refusal::NotAllowed);
            }
            if !s.accounts.contains_key(&to) {
                return Err(Refusal::NoSuchReceiver);
            }
            s.debit_embers(from, amount)?;
            s.credit_embers(to, amount);
        }
    }
    Ok(())
}

/// An invite: a new account, a grant from the sender's own MINE, and the sender recorded as its
/// inviter (GDD 9.3, 9.5).
fn invite(s: &mut State, from: AccountId, to: AccountId, amount: Amount) -> Result<(), Refusal> {
    if s.is_service_key(&from) {
        return Err(Refusal::NotAllowed);
    }
    if s.accounts.contains_key(&to) {
        return Err(Refusal::AccountExists);
    }
    if amount < s.params.min_new_account {
        return Err(Refusal::NewAccountTooSmall);
    }
    s.debit(from, amount)?;
    s.credit(to, amount);
    s.account(to).inviter = Some(from);
    Ok(())
}

/// The faucet's grant of bound MINE (GDD 9.3). The check of device and rate is the project's, off
/// the chain; the kernel holds the amounts, the day's counts and one first grant an account.
fn grant(s: &mut State, signer: AccountId, to: AccountId, daily: bool) -> Result<(), Refusal> {
    if signer != s.params.keys.faucet_operator
        || s.is_service_key(&to)
        || to == s.params.keys.treasury
    {
        return Err(Refusal::NotAllowed);
    }
    // A grant is a fixed number of lowest buy-ins and moves with the ladder (invariant 16). The
    // faucet's budget is its account, which halves with the treasury's credit.
    let amount = s.grant(daily);
    let (made, most) = if daily {
        (s.budgets.lights, s.params.daily_lights_a_day)
    } else {
        (s.budgets.first_grants, s.params.first_grants_a_day)
    };
    if !s.opened.faucet
        || amount == 0
        || made >= most
        || s.rule_balance(RuleAccount::Faucet) < amount
    {
        return Err(Refusal::FaucetShut);
    }
    let today = s.day + 1;
    let (granted, light_day) = s
        .accounts
        .get(&to)
        .map_or((false, 0), |a| (a.granted, a.light_day));
    if (daily && (!granted || light_day == today)) || (!daily && granted) {
        return Err(Refusal::AlreadyGranted);
    }
    s.rule_sub(RuleAccount::Faucet, amount);
    let account = s.account(to);
    account.bound = add(account.bound, amount);
    if daily {
        account.light_day = today;
        s.budgets.lights += 1;
    } else {
        account.granted = true;
        s.budgets.first_grants += 1;
    }
    Ok(())
}

/// One decision of the table layer.
fn table(
    s: &mut State,
    input: &TableInput,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match input {
        TableInput::Open {
            table,
            game,
            lobby,
            seats,
            refundable,
        } => tables::open(s, *table, *game, *lobby, seats, *refundable),
        TableInput::Release { lobby, key } => tables::release(s, *lobby, *key),
        TableInput::HouseSettle {
            round,
            returned,
            jackpot,
        } => crate::house::settle(s, *round, *returned, *jackpot, fx),
        TableInput::HousePool { game, terms } => crate::jackpot::open(s, *game, *terms),
        TableInput::HousePoolEnd { game, pick } => crate::jackpot::end(s, *game, *pick, fx),
        TableInput::HouseRaise { round, amount, key } => raise(s, *round, *amount, *key, fx),
        TableInput::HouseStep {
            round,
            cost,
            cost_frac,
        } => crate::house::step(s, *round, *cost, *cost_frac, fx),
        TableInput::HouseReturn { round } => {
            crate::house::give_back(s, *round, crate::effect::Returned::House, fx)
        }
        TableInput::Settle { table, split } => tables::settle(s, *table, split, false, fx),
        TableInput::SettlePot {
            table,
            pot,
            split,
            rake_by_seat,
        } => tables::settle_pot(s, *table, *pot, split, rake_by_seat, fx),
        TableInput::Fault { table, standings } => {
            tables::fault(s, *table, standings.as_deref(), fx)
        }
        TableInput::Pool { business, call } => {
            crate::biz::call(s, *business, item, call.clone(), fx)
        }
        TableInput::FwdHouseSettle { id, returned } => forward::house_settle(s, *id, *returned, fx),
    }
}

/// One decision of the chain's own rules.
fn chain(
    s: &mut State,
    input: &ChainInput,
    item: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match input {
        ChainInput::AnnounceBigBang { epoch } => {
            let notice = s.params.window_days * s.params.day_epochs;
            let earliest = s.params.big_bang_min_days * s.params.day_epochs;
            if s.ending.announced != 0
                || s.ending.done
                || *epoch < s.epoch.saturating_add(notice)
                || *epoch < earliest
                || *epoch >= s.params.backstop_epoch
            {
                return Err(Refusal::BadAnnouncement);
            }
            s.ending.announced = *epoch + 1;
        }
        ChainInput::SetPlace { index, holder } => {
            if *index as usize >= s.places.len() {
                return Err(Refusal::NoSuchPlace);
            }
            if let PlaceHolder::Outsider(id) = holder {
                if *id == s.params.keys.treasury || s.is_service_key(id) {
                    return Err(Refusal::NotAllowed);
                }
                // A validator's registered account earns no Embers from here on (GDD 9.5).
                s.barred.insert(*id);
                let _ = market::cancel_waiting(s, *id);
                s.account(*id).instructions = Instructions::default();
            }
            let was = s.places[*index as usize];
            s.places[*index as usize] = *holder;
            // An operator that holds no place any more is an ordinary account again.
            if let PlaceHolder::Outsider(old) = was {
                if !s.places.contains(&PlaceHolder::Outsider(old)) {
                    s.barred.remove(&old);
                }
            }
        }
        ChainInput::Evidence { reporter } => {
            let bounty = s.params.evidence_bounty;
            if s.is_service_key(reporter) {
                return Err(Refusal::NotAllowed);
            }
            if bounty == 0 || s.rule_balance(RuleAccount::Evidence) < bounty {
                return Err(Refusal::EvidenceShort);
            }
            s.rule_sub(RuleAccount::Evidence, bounty);
            s.credit(*reporter, bounty);
        }
        ChainInput::GameReleased { game } => {
            s.suspended.remove(game);
        }
        ChainInput::HouseGame { game, on } => crate::house::switch(s, *game, *on)?,
        ChainInput::HouseWindDown => crate::house::wind_down(s, fx)?,
        ChainInput::HouseRetire => crate::house::retire(s, fx)?,
        ChainInput::FwdWindDown => forward::wind_down(s, fx)?,
        ChainInput::FwdRetire => forward::retire(s, fx)?,
        ChainInput::Notice { change, epoch } => announce(s, *change, *epoch)?,
        ChainInput::PoolAdmin { business, call } => {
            crate::biz::admin(s, *business, item, call.as_ref().clone(), fx)?
        }
        ChainInput::ArtAdmin { call } => crate::art::admin(s, call, fx)?,
        ChainInput::SpotCreatePool {
            asset,
            fee_bps,
            holder_fee_bps,
        } => spot::create_pool(s, *asset, *fee_bps, *holder_fee_bps, fx)?,
        // The PERP product's authority surface (PERP-PRODUCT §7.2): the underlier's admission
        // battery must pass before the pool's `AdmitProduct` and the market leaf land.
        ChainInput::Perp { call } => crate::perp::admin(s, item, call.as_ref(), fx)?,
        ChainInput::MmRebalance { venue, max_mine } => {
            crate::mm_guard::rebalance(s, *venue, *max_mine, fx)?
        }
    }
    Ok(())
}
