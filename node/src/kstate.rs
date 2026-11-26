//! The money kernel's whole state as bytes, and back: what a snapshot asks of the kernel.
//!
//! The kernel has no byte form of its own (`docs/build/KERNEL.md`, section 11, row 1). Its state
//! is exactly its leaves under the state root (`exec::Chain::leaves`): one for each account,
//! stake, held buy-in, table, delegation, waiting swap and day's revenue entry, and one for
//! everything not kept by key. So the bytes here are those leaves, as `kcodec` writes them, and
//! reading them back is `kcodec`'s readers. The parameters are not in the bytes: they are the
//! chain's, and whoever restores holds them from genesis. The two indexes of waiting swaps are
//! built again from the swaps.
//!
//! This is the one place the node needs the kernel's state to round-trip. It is written for the
//! kernel of decisions 1 to 71 (`lane/kernel2`): mining shares of hours not yet final are a
//! collection of their own, and the parameters a notice can change are read back from the
//! globals. When the kernel has an encoding of its own, [`KernelBytes`] is implemented with it
//! and this file goes.
use crate::{
    codec::{Reader, Writer},
    kcodec,
};
use mine_kernel::{store::Map, AccountId, Amount, Asset, Params, State, TableId};

/// A kernel state that can be written to bytes and read back under the chain's parameters.
pub trait KernelBytes: Sized {
    /// The whole state. Two states with the same bytes are the same state.
    fn to_bytes(&self) -> Vec<u8>;
    /// The state the bytes hold, under `params`. None if they are not a state.
    fn from_bytes(params: Params, bytes: &[u8]) -> Option<Self>;
}

fn amounts(w: &mut Writer, map: &Map<AccountId, Amount>) {
    w.count(map.len());
    for (id, v) in map {
        w.fixed(&id.0);
        w.u128(*v);
    }
}

fn read_amounts(r: &mut Reader<'_>) -> Option<Map<AccountId, Amount>> {
    let mut map = Map::new();
    for _ in 0..r.count_of(48)? {
        map.insert(AccountId(r.arr()?), r.u128()?);
    }
    Some(map)
}

impl KernelBytes for State {
    fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(&kcodec::globals(self));
        w.count(self.accounts.len());
        for (id, a) in &self.accounts {
            w.fixed(&id.0);
            w.bytes(&kcodec::account(a));
        }
        w.count(self.stakes.len());
        for (id, s) in &self.stakes {
            w.fixed(&id.0);
            w.bytes(&kcodec::stake(s));
        }
        w.count(self.shares.len());
        for ((epoch, id), s) in &self.shares {
            w.u64(*epoch);
            w.fixed(&id.0);
            w.bytes(&kcodec::share(s));
        }
        w.count(self.holds.len());
        for ((lobby, id), h) in &self.holds {
            kcodec::lobby(&mut w, lobby);
            w.fixed(&id.0);
            w.bytes(&kcodec::hold(h));
        }
        w.count(self.tables.len());
        for (id, t) in &self.tables {
            w.u64(id.0);
            w.bytes(&kcodec::table(t));
        }
        w.count(self.sessions.len());
        for (id, s) in &self.sessions {
            w.fixed(&id.0);
            w.bytes(&kcodec::session(s));
        }
        w.count(self.waiting.len());
        for (id, x) in &self.waiting {
            w.fixed(&id.0);
            w.bytes(&kcodec::waiting(x));
        }
        amounts(&mut w, &self.revenue.played_today);
        amounts(&mut w, &self.revenue.played_closed);
        w.count(self.keys.len());
        for (id, ring) in &self.keys {
            w.fixed(&id.0);
            w.bytes(&kcodec::keys(ring));
        }
        w.bytes(&kcodec::forward(self));
        w.count(self.positions.len());
        for (id, p) in &self.positions {
            w.fixed(&id.0);
            w.bytes(&kcodec::position(p));
        }
        w.count(self.settled.len());
        for (contract, x) in &self.settled {
            w.u32(*contract);
            w.bytes(&kcodec::settled(x));
        }
        w.count(self.fwd_queue.len());
        for (entry, q) in &self.fwd_queue {
            w.u64(*entry);
            w.bytes(&kcodec::house_queued(q));
        }
        w.count(self.fwd_obligations.len());
        for (id, o) in &self.fwd_obligations {
            w.u64(*id);
            w.bytes(&kcodec::fwd_obligation(o));
        }
        w.bytes(&kcodec::house_bank(&self.house));
        w.count(self.house_rounds.len());
        for (id, x) in &self.house_rounds {
            w.u64(*id);
            w.bytes(&kcodec::house_round(x));
        }
        w.count(self.house_shared.len());
        for (id, x) in &self.house_shared {
            w.u64(*id);
            w.bytes(&kcodec::house_shared(x));
        }
        w.count(self.house_queue.len());
        for (entry, q) in &self.house_queue {
            w.u64(*entry);
            w.bytes(&kcodec::house_queued(q));
        }
        w.count(self.house_tables.len());
        for (game, x) in &self.house_tables {
            w.u32(game.0);
            w.bytes(&kcodec::house_exposure(x));
        }
        w.count(self.house_edge.len());
        for (id, a) in &self.house_edge {
            w.fixed(&id.0);
            w.bytes(&kcodec::edge_account(a));
        }
        w.count(self.house_pending.len());
        for (day, v) in &self.house_pending {
            w.u64(*day);
            w.u128(*v);
        }
        w.count(self.house_closes.len());
        for (day, v) in &self.house_closes {
            w.u64(*day);
            w.u128(*v);
        }
        w.count(self.house_pools.len());
        for (game, p) in &self.house_pools {
            w.u32(game.0);
            w.bytes(&kcodec::jackpot_pool(p));
        }
        w.count(self.house_days.len());
        for (id, t) in &self.house_days {
            w.fixed(&id.0);
            w.bytes(&kcodec::day_tally(t));
        }
        w.bytes(&kcodec::hearth(&self.hearth));
        // The business pools (`docs/build/BUSINESS-POOL.md`): each keyed collection in the
        // order `State` declares it.
        w.count(self.biz_pools.len());
        for (b, p) in &self.biz_pools {
            w.u32(b.0);
            w.bytes(&kcodec::biz_pool(p));
        }
        w.count(self.biz_obligations.len());
        for ((b, n), o) in &self.biz_obligations {
            w.u32(b.0);
            w.u64(*n);
            w.bytes(&kcodec::biz_obligation(o));
        }
        w.count(self.biz_queue.len());
        for ((b, n), q) in &self.biz_queue {
            w.u32(b.0);
            w.u64(*n);
            w.bytes(&kcodec::biz_queued(q));
        }
        w.count(self.biz_claims.len());
        for ((b, n), c) in &self.biz_claims {
            w.u32(b.0);
            w.u64(*n);
            w.bytes(&kcodec::biz_funded(c));
        }
        w.count(self.biz_accounts.len());
        for ((b, id), a) in &self.biz_accounts {
            w.u32(b.0);
            w.fixed(&id.0);
            w.bytes(&kcodec::biz_holder(a));
        }
        w.count(self.biz_pending.len());
        for ((b, p), v) in &self.biz_pending {
            w.u32(b.0);
            w.u64(*p);
            w.u128(*v);
        }
        w.count(self.biz_closes.len());
        for ((b, p), v) in &self.biz_closes {
            w.u32(b.0);
            w.u64(*p);
            w.u128(*v);
        }
        w.count(self.biz_products.len());
        for ((b, p), e) in &self.biz_products {
            w.u32(b.0);
            w.u32(p.0);
            w.bytes(&kcodec::biz_product(e));
        }
        w.count(self.biz_exposure.len());
        for ((b, p), v) in &self.biz_exposure {
            w.u32(b.0);
            w.u32(p.0);
            w.u128(*v);
        }
        w.count(self.biz_payables.len());
        for ((b, y), v) in &self.biz_payables {
            w.u32(b.0);
            w.u8(y.kind);
            w.fixed(&y.id);
            w.u128(*v);
        }
        w.count(self.biz_receipts.len());
        for (key, x) in &self.biz_receipts {
            w.u32(key.business.0);
            w.u32(key.product.0);
            w.u64(key.activity);
            w.bytes(&kcodec::biz_receipt(x));
        }
        w.count(self.biz_windows.len());
        for ((b, p, n), v) in &self.biz_windows {
            w.u32(b.0);
            w.u32(p.0);
            w.u64(*n);
            w.u128(*v);
        }
        // The PERP product (`docs/build/PERP-PRODUCT.md` §3): its listings, positions and
        // the liquidation index, each keyed collection in the order `State` declares it.
        w.count(self.perp_markets.len());
        for (p, m) in &self.perp_markets {
            w.u32(p.0);
            w.bytes(&kcodec::perp_market(m));
        }
        w.count(self.perp_positions.len());
        for ((b, n), x) in &self.perp_positions {
            w.u32(b.0);
            w.u64(*n);
            w.bytes(&kcodec::perp_position(x));
        }
        w.count(self.perp_open.len());
        for (key, _) in &self.perp_open {
            w.u32(key.0 .0);
            w.u32(key.1);
            w.u8(key.2);
            w.u128(key.3);
            w.u64(key.4);
        }
        w.count(self.biz_matches.len());
        for ((b, p, n), m) in &self.biz_matches {
            w.u32(b.0);
            w.u32(p.0);
            w.u64(*n);
            w.bytes(&kcodec::biz_match(m));
        }
        w.count(self.art_releases.len());
        for (id, rel) in &self.art_releases {
            w.u32(*id);
            w.bytes(&kcodec::art_release(rel));
        }
        w.count(self.art_tokens.len());
        for ((rel, ser), tok) in &self.art_tokens {
            w.u32(*rel);
            w.u32(*ser);
            w.bytes(&kcodec::art_token(tok));
        }
        w.count(self.art_release_scripts.len());
        for (id, script) in &self.art_release_scripts {
            w.u32(*id);
            w.bytes(&kcodec::art_release_script(script));
        }
        w.count(self.art_release_script_chunks.len());
        for ((rel, idx), chunk) in &self.art_release_script_chunks {
            w.u32(*rel);
            w.u32(*idx);
            w.bytes(chunk);
        }
        w.count(self.art_dependencies.len());
        for (id, dep) in &self.art_dependencies {
            w.u32(*id);
            w.bytes(&kcodec::art_dependency(dep));
        }
        w.count(self.art_dep_chunks.len());
        for ((dep_id, idx), chunk) in &self.art_dep_chunks {
            w.u32(*dep_id);
            w.u32(*idx);
            w.bytes(chunk);
        }
        w.count(self.spot_pools.len());
        for (a, p) in &self.spot_pools {
            kcodec::spot_asset(&mut w, *a);
            w.bytes(&kcodec::spot_pool(p));
        }
        w.count(self.spot_lp.len());
        for ((a, id), v) in &self.spot_lp {
            kcodec::spot_asset(&mut w, *a);
            w.fixed(&id.0);
            w.u128(*v);
        }
        w.count(self.spot_limits.len());
        for ((a, id), l) in &self.spot_limits {
            kcodec::spot_asset(&mut w, *a);
            w.fixed(&id.0);
            w.bytes(&kcodec::spot_limit(l));
        }
        w.bytes(&kcodec::mm_guard(&self.mm_guard));
        // Explicit tagged tail sections (resolving custody vs. meme_markets vs. liquidity_ext).
        // Tags must be written in strictly ascending order:
        //   0x01 = custody vaults
        //   0x02 = meme_markets + meme_holders
        //   0x03 = D-505 external_balances, bridge, bonds, oracle feeds, art burn bitmap, RSD, loss_claim
        //   0x04 = D-495 unified vote-escrow pools & locks
        //   0x05 = D-493/D-495 quoting_vault, markets, ladders, quotes, scores, ndf_guard, odds book
        if !self.custody.is_empty() {
            w.u8(0x01);
            w.count(self.custody.len());
            for (id, vault) in &self.custody {
                w.fixed(&id.0);
                w.bytes(&kcodec::custody(vault));
            }
        }
        if let Some(market) = self.meme_markets.get(&()) {
            w.u8(0x02);
            w.bytes(&kcodec::meme_market(market));
            w.count(self.meme_holders.len());
            for (who, holder) in &self.meme_holders {
                w.fixed(&who.0);
                w.u128(*holder);
            }
        }
        let has_d505 = !self.external_balances.is_empty()
            || self.bridge != mine_kernel::BridgeState::default()
            || !self.validator_bonds.is_empty()
            || !self.oracle_feeds.is_empty()
            || !self.art_burn_bitmap.is_empty()
            || !self.storage_deposits.is_empty()
            || self.loss_claim.is_some()
            || !self.loss_claim_nullifiers.is_empty();
        if has_d505 {
            w.u8(0x03);
            w.count(self.external_balances.len());
            for ((id, asset), v) in &self.external_balances {
                w.fixed(&id.0);
                w.u32(asset.0);
                w.u128(*v);
            }
            w.bytes(&kcodec::bridge_state(&self.bridge));
            w.count(self.validator_bonds.len());
            for (id, b) in &self.validator_bonds {
                w.fixed(&id.0);
                w.bytes(&kcodec::validator_bond(b));
            }
            w.count(self.oracle_feeds.len());
            for (id, f) in &self.oracle_feeds {
                w.u32(*id);
                w.bytes(&kcodec::oracle_feed(f));
            }
            w.count(self.art_burn_bitmap.len());
            for ((rel, word), bits) in &self.art_burn_bitmap {
                w.u32(*rel);
                w.u32(*word);
                w.fixed(bits);
            }
            w.count(self.storage_deposits.len());
            for ((kind, key), dep) in &self.storage_deposits {
                w.u8(*kind);
                w.bytes(key);
                w.bytes(&kcodec::storage_deposit(dep));
            }
            w.bool(self.loss_claim.is_some());
            if let Some(cfg) = &self.loss_claim {
                w.bytes(&kcodec::loss_claim_config(cfg));
            }
            w.count(self.loss_claim_nullifiers.len());
            for (page, bits) in &self.loss_claim_nullifiers {
                w.u16(*page);
                w.bytes(bits);
            }
        }
        if !self.ve_pools.is_empty()
            || !self.ve_locks.is_empty()
            || !self.ve_epoch_deltas.is_empty()
            || !self.ve_epoch_snapshots.is_empty()
        {
            w.u8(0x04);
            w.count(self.ve_pools.len());
            for (token, pool) in &self.ve_pools {
                w.u8(token.tag());
                w.bytes(&kcodec::ve_pool(pool));
            }
            w.count(self.ve_locks.len());
            for ((token, who), lock) in &self.ve_locks {
                w.u8(token.tag());
                w.fixed(&who.0);
                w.bytes(&kcodec::ve_lock(lock));
            }
            w.count(self.ve_epoch_deltas.len());
            for ((token, epoch), d) in &self.ve_epoch_deltas {
                w.u8(token.tag());
                w.u64(*epoch);
                w.bytes(&kcodec::ve_epoch_delta(d));
            }
            w.count(self.ve_epoch_snapshots.len());
            for ((token, epoch), snap) in &self.ve_epoch_snapshots {
                w.u8(token.tag());
                w.u64(*epoch);
                w.bytes(&kcodec::ve_epoch_snapshot(snap));
            }
        }
        let has_liquidity_ext = self.quoting_vault != mine_kernel::ProtocolVault::default()
            || !self.vault_markets.is_empty()
            || !self.fee_splits.is_empty()
            || !self.spot_ladders.is_empty()
            || !self.spot_quotes.is_empty()
            || !self.maker_scores.is_empty()
            || self.ndf_guard != mine_kernel::NdfVwapGuard::default()
            || !self.odds_markets.is_empty()
            || !self.odds_orders.is_empty()
            || !self.odds_positions.is_empty()
            || !self.odds_seasons.is_empty();
        if has_liquidity_ext {
            w.u8(0x05);
            w.bytes(&kcodec::quoting_vault(&self.quoting_vault));
            w.count(self.vault_markets.len());
            for (m, vm) in &self.vault_markets {
                kcodec::quoted_market(&mut w, *m);
                w.bytes(&kcodec::vault_market(vm));
            }
            w.count(self.fee_splits.len());
            for (p, b) in &self.fee_splits {
                kcodec::fee_product(&mut w, *p);
                w.bytes(&kcodec::fee_bucket(b));
            }
            w.count(self.spot_ladders.len());
            for (a, l) in &self.spot_ladders {
                kcodec::spot_asset(&mut w, *a);
                w.bytes(&kcodec::spot_ladder(l));
            }
            w.count(self.spot_quotes.len());
            for ((a, who), q) in &self.spot_quotes {
                kcodec::spot_asset(&mut w, *a);
                w.fixed(&who.0);
                w.bytes(&kcodec::maker_quote(q));
            }
            w.count(self.maker_scores.len());
            for (who, sc) in &self.maker_scores {
                w.fixed(&who.0);
                w.bytes(&kcodec::maker_score(sc));
            }
            w.bytes(&kcodec::ndf_guard(&self.ndf_guard));
            w.count(self.odds_markets.len());
            for (id, m) in &self.odds_markets {
                w.u32(*id);
                w.bytes(&kcodec::odds_market(m));
            }
            w.count(self.odds_orders.len());
            for ((mid, oid), o) in &self.odds_orders {
                w.u32(*mid);
                w.u64(*oid);
                w.bytes(&kcodec::odds_order(o));
            }
            w.count(self.odds_positions.len());
            for ((mid, who), p) in &self.odds_positions {
                w.u32(*mid);
                w.fixed(&who.0);
                w.bytes(&kcodec::odds_position(p));
            }
            w.count(self.odds_seasons.len());
            for (sid, sea) in &self.odds_seasons {
                w.u32(*sid);
                w.bytes(&kcodec::odds_season(sea));
            }
        }
        if !self.spot_lp_rewards.is_empty() {
            w.u8(0x06);
            w.count(self.spot_lp_rewards.len());
            for ((a, who), rew) in &self.spot_lp_rewards {
                kcodec::spot_asset(&mut w, *a);
                w.fixed(&who.0);
                w.bytes(&kcodec::spot_lp_reward(rew));
            }
        }
        if !self.drop_graduations.is_empty() || !self.grad_commits.is_empty() {
            w.u8(0x07);
            w.count(self.drop_graduations.len());
            for (a, g) in &self.drop_graduations {
                kcodec::spot_asset(&mut w, *a);
                w.bytes(&kcodec::drop_graduation(g));
            }
            w.count(self.grad_commits.len());
            for ((a, who), c) in &self.grad_commits {
                kcodec::spot_asset(&mut w, *a);
                w.fixed(&who.0);
                w.bytes(&kcodec::grad_commit(c));
            }
        }
        if !self.meme_auctions.is_empty()
            || !self.meme_tickers.is_empty()
            || !self.meme_ticker_holders.is_empty()
        {
            w.u8(0x08);
            w.count(self.meme_auctions.len());
            for (t, a) in &self.meme_auctions {
                kcodec::ticker_key(&mut w, *t);
                w.bytes(&kcodec::meme_auction(a));
            }
            w.count(self.meme_tickers.len());
            for (t, m) in &self.meme_tickers {
                kcodec::ticker_key(&mut w, *t);
                w.bytes(&kcodec::meme_ticker(m));
            }
            w.count(self.meme_ticker_holders.len());
            for ((t, who), held) in &self.meme_ticker_holders {
                kcodec::ticker_key(&mut w, *t);
                w.fixed(&who.0);
                w.u128(*held);
            }
        }
        if self.season1_points.is_some() || !self.season1_points_nullifiers.is_empty() {
            w.u8(0x09);
            w.bool(self.season1_points.is_some());
            if let Some(cfg) = &self.season1_points {
                w.bytes(&kcodec::season1_points_state(cfg));
            }
            w.count(self.season1_points_nullifiers.len());
            for (page, bits) in &self.season1_points_nullifiers {
                w.u16(*page);
                w.bytes(bits);
            }
        }
        w.0
    }

    fn from_bytes(params: Params, bytes: &[u8]) -> Option<State> {
        let mut r = Reader::new(bytes);
        let mut s = State::genesis(params).ok()?;
        // The parameters a notice can change come back with the globals; the rest are the
        // chain's, from genesis.
        if !kcodec::read_globals(&mut s, r.bytes()?) {
            return None;
        }
        let project: Vec<AccountId> = s.accounts.keys().copied().collect();
        s.accounts = Map::new();
        for _ in 0..r.count_of(36)? {
            s.accounts
                .insert(AccountId(r.arr()?), kcodec::read_account(r.bytes()?)?);
        }
        // The index of accounts young enough to be newcomers is a function of the accounts:
        // every account made after genesis, until the day it passes `invite_to_day` (the kernel
        // prunes it at each day's start).
        for (id, account) in &s.accounts {
            if !project.contains(id)
                && account.born_day.saturating_add(s.params.invite_to_day) > s.day
            {
                s.born.insert((account.born_day, *id));
            }
        }
        for _ in 0..r.count_of(36)? {
            s.stakes
                .insert(AccountId(r.arr()?), kcodec::read_stake(r.bytes()?)?);
        }
        for _ in 0..r.count_of(44)? {
            let epoch = r.u64()?;
            s.shares.insert(
                (epoch, AccountId(r.arr()?)),
                kcodec::read_share(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(45)? {
            let lobby = kcodec::read_lobby(&mut r)?;
            s.holds
                .insert((lobby, AccountId(r.arr()?)), kcodec::read_hold(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.tables
                .insert(TableId(r.u64()?), kcodec::read_table(r.bytes()?)?);
        }
        for _ in 0..r.count_of(36)? {
            s.sessions
                .insert(AccountId(r.arr()?), kcodec::read_session(r.bytes()?)?);
        }
        for _ in 0..r.count_of(36)? {
            let id = AccountId(r.arr()?);
            let waiting = kcodec::read_waiting(r.bytes()?)?;
            match waiting.sell {
                Asset::Ember => s.waiting_sell_embers.insert((waiting.price_key, id)),
                Asset::Mine => s.waiting_sell_mine.insert((waiting.price_key, id)),
            };
            s.waiting.insert(id, waiting);
        }
        s.revenue.played_today = read_amounts(&mut r)?;
        s.revenue.played_closed = read_amounts(&mut r)?;
        for _ in 0..r.count_of(36)? {
            s.keys
                .insert(AccountId(r.arr()?), kcodec::read_keys(r.bytes()?)?);
        }
        (s.forward, s.rewards) = kcodec::read_forward(r.bytes()?)?;
        for _ in 0..r.count_of(36)? {
            s.positions
                .insert(AccountId(r.arr()?), kcodec::read_position(r.bytes()?)?);
        }
        for _ in 0..r.count_of(8)? {
            s.settled
                .insert(r.u32()?, kcodec::read_settled(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.fwd_queue
                .insert(r.u64()?, kcodec::read_house_queued(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.fwd_obligations
                .insert(r.u64()?, kcodec::read_fwd_obligation(r.bytes()?)?);
        }
        s.house = kcodec::read_house_bank(r.bytes()?)?;
        for _ in 0..r.count_of(12)? {
            s.house_rounds
                .insert(r.u64()?, kcodec::read_house_round(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.house_shared
                .insert(r.u64()?, kcodec::read_house_shared(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.house_queue
                .insert(r.u64()?, kcodec::read_house_queued(r.bytes()?)?);
        }
        for _ in 0..r.count_of(8)? {
            s.house_tables.insert(
                mine_kernel::GameId(r.u32()?),
                kcodec::read_house_exposure(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(36)? {
            s.house_edge
                .insert(AccountId(r.arr()?), kcodec::read_edge_account(r.bytes()?)?);
        }
        for _ in 0..r.count_of(24)? {
            s.house_pending.insert(r.u64()?, r.u128()?);
        }
        for _ in 0..r.count_of(24)? {
            s.house_closes.insert(r.u64()?, r.u128()?);
        }
        for _ in 0..r.count_of(8)? {
            s.house_pools.insert(
                mine_kernel::GameId(r.u32()?),
                kcodec::read_jackpot_pool(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(36)? {
            s.house_days
                .insert(AccountId(r.arr()?), kcodec::read_day_tally(r.bytes()?)?);
        }
        s.hearth = kcodec::read_hearth(r.bytes()?)?;
        s.biz_pools = Map::new();
        for _ in 0..r.count_of(8)? {
            s.biz_pools.insert(
                mine_kernel::BusinessId(r.u32()?),
                kcodec::read_biz_pool(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(16)? {
            s.biz_obligations.insert(
                (mine_kernel::BusinessId(r.u32()?), r.u64()?),
                kcodec::read_biz_obligation(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(16)? {
            s.biz_queue.insert(
                (mine_kernel::BusinessId(r.u32()?), r.u64()?),
                kcodec::read_biz_queued(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(16)? {
            s.biz_claims.insert(
                (mine_kernel::BusinessId(r.u32()?), r.u64()?),
                kcodec::read_biz_funded(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(40)? {
            s.biz_accounts.insert(
                (mine_kernel::BusinessId(r.u32()?), AccountId(r.arr()?)),
                kcodec::read_biz_holder(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(28)? {
            s.biz_pending
                .insert((mine_kernel::BusinessId(r.u32()?), r.u64()?), r.u128()?);
        }
        for _ in 0..r.count_of(28)? {
            s.biz_closes
                .insert((mine_kernel::BusinessId(r.u32()?), r.u64()?), r.u128()?);
        }
        for _ in 0..r.count_of(12)? {
            s.biz_products.insert(
                (
                    mine_kernel::BusinessId(r.u32()?),
                    mine_kernel::ProductId(r.u32()?),
                ),
                kcodec::read_biz_product(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(24)? {
            s.biz_exposure.insert(
                (
                    mine_kernel::BusinessId(r.u32()?),
                    mine_kernel::ProductId(r.u32()?),
                ),
                r.u128()?,
            );
        }
        for _ in 0..r.count_of(56)? {
            s.biz_payables.insert(
                (
                    mine_kernel::BusinessId(r.u32()?),
                    mine_kernel::biz::PayeeRef {
                        kind: r.u8()?,
                        id: r.arr()?,
                    },
                ),
                r.u128()?,
            );
        }
        for _ in 0..r.count_of(20)? {
            let key = mine_kernel::biz::ReceiptKey {
                business: mine_kernel::BusinessId(r.u32()?),
                product: mine_kernel::ProductId(r.u32()?),
                activity: r.u64()?,
            };
            s.biz_receipts
                .insert(key, kcodec::read_biz_receipt(r.bytes()?)?);
        }
        for _ in 0..r.count_of(32)? {
            s.biz_windows.insert(
                (
                    mine_kernel::BusinessId(r.u32()?),
                    mine_kernel::ProductId(r.u32()?),
                    r.u64()?,
                ),
                r.u128()?,
            );
        }
        for _ in 0..r.count_of(8)? {
            s.perp_markets.insert(
                mine_kernel::ProductId(r.u32()?),
                kcodec::read_perp_market(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(16)? {
            s.perp_positions.insert(
                (mine_kernel::BusinessId(r.u32()?), r.u64()?),
                kcodec::read_perp_position(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(32)? {
            s.perp_open.insert(
                (
                    mine_kernel::ProductId(r.u32()?),
                    r.u32()?,
                    r.u8()?,
                    r.u128()?,
                    r.u64()?,
                ),
                (),
            );
        }
        for _ in 0..r.count_of(12)? {
            s.biz_matches.insert(
                (
                    mine_kernel::BusinessId(r.u32()?),
                    mine_kernel::ProductId(r.u32()?),
                    r.u64()?,
                ),
                kcodec::read_biz_match(r.bytes()?)?,
            );
        }
        for _ in 0..r.count_of(8)? {
            s.art_releases
                .insert(r.u32()?, kcodec::read_art_release(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            let key = (r.u32()?, r.u32()?);
            let tok = kcodec::read_art_token(r.bytes()?)?;
            if !tok.revealed && !tok.burned {
                s.art_unrevealed.insert((tok.reveal_height, key.0, key.1));
            }
            s.art_tokens.insert(key, tok);
        }
        for _ in 0..r.count_of(8)? {
            s.art_release_scripts
                .insert(r.u32()?, kcodec::read_art_release_script(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.art_release_script_chunks
                .insert((r.u32()?, r.u32()?), r.bytes()?.to_vec());
        }
        for _ in 0..r.count_of(8)? {
            s.art_dependencies
                .insert(r.u32()?, kcodec::read_art_dependency(r.bytes()?)?);
        }
        for _ in 0..r.count_of(12)? {
            s.art_dep_chunks
                .insert((r.u32()?, r.u32()?), r.bytes()?.to_vec());
        }
        for _ in 0..r.count_of(5)? {
            let asset = kcodec::read_spot_asset(&mut r)?;
            s.spot_pools
                .insert(asset, kcodec::read_spot_pool(r.bytes()?)?);
        }
        for _ in 0..r.count_of(49)? {
            let asset = kcodec::read_spot_asset(&mut r)?;
            s.spot_lp.insert((asset, AccountId(r.arr()?)), r.u128()?);
        }
        for _ in 0..r.count_of(37)? {
            let asset = kcodec::read_spot_asset(&mut r)?;
            s.spot_limits.insert(
                (asset, AccountId(r.arr()?)),
                kcodec::read_spot_limit(r.bytes()?)?,
            );
        }
        s.mm_guard = kcodec::read_mm_guard(r.bytes()?)?;
        let mut last_tag = 0u8;
        while !r.done() {
            let tag = r.u8()?;
            if tag <= last_tag {
                return None;
            }
            last_tag = tag;
            match tag {
                0x01 => {
                    let count = r.count_of(36)?;
                    if count == 0 {
                        return None;
                    }
                    for _ in 0..count {
                        let id = AccountId(r.arr()?);
                        if !s.accounts.contains_key(&id) || s.custody.contains_key(&id) {
                            return None;
                        }
                        s.custody.insert(id, kcodec::read_custody(r.bytes()?)?);
                    }
                }
                0x02 => {
                    s.meme_markets
                        .insert((), kcodec::read_meme_market(r.bytes()?)?);
                    for _ in 0..r.count_of(48)? {
                        let who = AccountId(r.arr()?);
                        let holder = r.u128()?;
                        s.meme_holders.insert(who, holder);
                    }
                }
                0x03 => {
                    for _ in 0..r.count_of(52)? {
                        let id = AccountId(r.arr()?);
                        let asset = mine_kernel::AssetId(r.u32()?);
                        let v = r.u128()?;
                        s.external_balances.insert((id, asset), v);
                    }
                    s.bridge = kcodec::read_bridge_state(r.bytes()?)?;
                    for _ in 0..r.count_of(36)? {
                        let id = AccountId(r.arr()?);
                        s.validator_bonds
                            .insert(id, kcodec::read_validator_bond(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(8)? {
                        let id = r.u32()?;
                        s.oracle_feeds
                            .insert(id, kcodec::read_oracle_feed(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(40)? {
                        let rel = r.u32()?;
                        let word = r.u32()?;
                        let bits: [u8; 32] = r.arr()?;
                        s.art_burn_bitmap.insert((rel, word), bits);
                    }
                    for _ in 0..r.count_of(9)? {
                        let kind = r.u8()?;
                        let key = r.bytes()?.to_vec();
                        let dep = kcodec::read_storage_deposit(r.bytes()?)?;
                        s.storage_deposits.insert((kind, key), dep);
                    }
                    s.loss_claim = if r.bool()? {
                        Some(kcodec::read_loss_claim_config(r.bytes()?)?)
                    } else {
                        None
                    };
                    for _ in 0..r.count_of(6)? {
                        let page = r.u16()?;
                        let raw = r.bytes()?;
                        let bits: [u8; 4096] = raw.try_into().ok()?;
                        s.loss_claim_nullifiers.insert(page, bits);
                    }
                }
                0x04 => {
                    for _ in 0..r.count_of(5)? {
                        let token = mine_kernel::StakeToken::from_tag(r.u8()?)?;
                        s.ve_pools.insert(token, kcodec::read_ve_pool(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(37)? {
                        let token = mine_kernel::StakeToken::from_tag(r.u8()?)?;
                        let who = AccountId(r.arr()?);
                        s.ve_locks
                            .insert((token, who), kcodec::read_ve_lock(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(13)? {
                        let token = mine_kernel::StakeToken::from_tag(r.u8()?)?;
                        let epoch = r.u64()?;
                        s.ve_epoch_deltas
                            .insert((token, epoch), kcodec::read_ve_epoch_delta(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(13)? {
                        let token = mine_kernel::StakeToken::from_tag(r.u8()?)?;
                        let epoch = r.u64()?;
                        s.ve_epoch_snapshots.insert(
                            (token, epoch),
                            kcodec::read_ve_epoch_snapshot(r.bytes()?)?,
                        );
                    }
                }
                0x05 => {
                    s.quoting_vault = kcodec::read_quoting_vault(r.bytes()?)?;
                    for _ in 0..r.count_of(5)? {
                        let m = kcodec::read_quoted_market(&mut r)?;
                        s.vault_markets
                            .insert(m, kcodec::read_vault_market(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(5)? {
                        let p = kcodec::read_fee_product(&mut r)?;
                        s.fee_splits
                            .insert(p, kcodec::read_fee_bucket(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(5)? {
                        let a = kcodec::read_spot_asset(&mut r)?;
                        s.spot_ladders
                            .insert(a, kcodec::read_spot_ladder(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(37)? {
                        let a = kcodec::read_spot_asset(&mut r)?;
                        let who = AccountId(r.arr()?);
                        s.spot_quotes
                            .insert((a, who), kcodec::read_maker_quote(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(36)? {
                        let who = AccountId(r.arr()?);
                        s.maker_scores
                            .insert(who, kcodec::read_maker_score(r.bytes()?)?);
                    }
                    s.ndf_guard = kcodec::read_ndf_guard(r.bytes()?)?;
                    for _ in 0..r.count_of(8)? {
                        let id = r.u32()?;
                        s.odds_markets
                            .insert(id, kcodec::read_odds_market(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(16)? {
                        let mid = r.u32()?;
                        let oid = r.u64()?;
                        s.odds_orders
                            .insert((mid, oid), kcodec::read_odds_order(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(40)? {
                        let mid = r.u32()?;
                        let who = AccountId(r.arr()?);
                        s.odds_positions
                            .insert((mid, who), kcodec::read_odds_position(r.bytes()?)?);
                    }
                    for _ in 0..r.count_of(8)? {
                        let sid = r.u32()?;
                        s.odds_seasons
                            .insert(sid, kcodec::read_odds_season(r.bytes()?)?);
                    }
                }
                0x06 => {
                    for _ in 0..r.count_of(37)? {
                        let a = kcodec::read_spot_asset(&mut r)?;
                        let who = AccountId(r.arr()?);
                        s.spot_lp_rewards
                            .insert((a, who), kcodec::read_spot_lp_reward(r.bytes()?)?);
                    }
                }
                0x07 => {
                    s.drop_graduations = Map::new();
                    for _ in 0..r.count_of(9)? {
                        let a = kcodec::read_spot_asset(&mut r)?;
                        s.drop_graduations
                            .insert(a, kcodec::read_drop_graduation(r.bytes()?)?);
                    }
                    s.grad_commits = Map::new();
                    for _ in 0..r.count_of(37)? {
                        let a = kcodec::read_spot_asset(&mut r)?;
                        let who = AccountId(r.arr()?);
                        s.grad_commits
                            .insert((a, who), kcodec::read_grad_commit(r.bytes()?)?);
                    }
                }
                0x08 => {
                    s.meme_auctions = Map::new();
                    for _ in 0..r.count_of(13)? {
                        let t = kcodec::read_ticker_key(&mut r)?;
                        s.meme_auctions
                            .insert(t, kcodec::read_meme_auction(r.bytes()?)?);
                    }
                    s.meme_tickers = Map::new();
                    for _ in 0..r.count_of(13)? {
                        let t = kcodec::read_ticker_key(&mut r)?;
                        s.meme_tickers
                            .insert(t, kcodec::read_meme_ticker(r.bytes()?)?);
                    }
                    s.meme_ticker_holders = Map::new();
                    for _ in 0..r.count_of(57)? {
                        let t = kcodec::read_ticker_key(&mut r)?;
                        let who = AccountId(r.arr()?);
                        let held = r.u128()?;
                        s.meme_ticker_holders.insert((t, who), held);
                    }
                }
                0x09 => {
                    s.season1_points = if r.bool()? {
                        Some(kcodec::read_season1_points_state(r.bytes()?)?)
                    } else {
                        None
                    };
                    s.season1_points_nullifiers = Map::new();
                    for _ in 0..r.count_of(6)? {
                        let page = r.u16()?;
                        let raw = r.bytes()?;
                        let bits: [u8; 4096] = raw.try_into().ok()?;
                        s.season1_points_nullifiers.insert(page, bits);
                    }
                }
                _ => return None,
            }
        }
        // Rebuild derived O(log N) indices cleanly from primary maps (D-505).
        for (id, st) in &s.stakes {
            if st.leaving > 0 {
                s.stake_expiries.insert((st.leave_day, *id));
            }
            if st.lock_end_day > 0 {
                s.stake_expiries.insert((st.lock_end_day, *id));
            }
        }
        for (id, t) in &s.house_days {
            s.house_day_active.insert((t.day, *id));
        }
        for (id, a) in &s.house_edge {
            for (d, _) in &a.pending {
                s.house_pending_accounts.insert((*d, *id));
            }
        }
        for ((b, id), a) in &s.biz_accounts {
            for (p, _) in &a.pending {
                s.biz_pending_accounts.insert((*b, *p, *id));
            }
        }
        for (key, rec) in &s.biz_receipts {
            s.biz_receipt_expiries.insert((rec.height, *key));
        }
        for ((asset, id), l) in &s.spot_limits {
            s.spot_limit_index
                .insert((*asset, l.side, l.price_key, *id));
        }
        for ((asset, id), rew) in &s.spot_lp_rewards {
            if rew.pending_shares > 0 {
                s.spot_lp_maturities
                    .insert((*asset, rew.pending_eligible_epoch, *id));
            }
        }
        if s.custody_beneficiaries
            .iter()
            .flatten()
            .any(|id| !s.custody.contains_key(id))
        {
            return None;
        }
        r.done().then_some(s)
    }
}
