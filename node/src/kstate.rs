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
        r.done().then_some(s)
    }
}
