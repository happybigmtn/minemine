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
//! This is the one place the node needs the kernel's state to round-trip. When the kernel has an
//! encoding of its own, [`KernelBytes`] is implemented with it and this file goes.
use crate::{
    codec::{Reader, Writer},
    kcodec,
};
use mine_kernel::{AccountId, Amount, Asset, Params, State, TableId};
use std::collections::BTreeMap;

/// A kernel state that can be written to bytes and read back under the chain's parameters.
pub trait KernelBytes: Sized {
    /// The whole state. Two states with the same bytes are the same state.
    fn to_bytes(&self) -> Vec<u8>;
    /// The state the bytes hold, under `params`. None if they are not a state.
    fn from_bytes(params: Params, bytes: &[u8]) -> Option<Self>;
}

fn amounts(w: &mut Writer, map: &BTreeMap<AccountId, Amount>) {
    w.count(map.len());
    for (id, v) in map {
        w.fixed(&id.0);
        w.u128(*v);
    }
}

fn read_amounts(r: &mut Reader<'_>) -> Option<BTreeMap<AccountId, Amount>> {
    let mut map = BTreeMap::new();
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
        let r = &self.revenue;
        for map in [
            &r.play_today,
            &r.play_closed,
            &r.invite_today,
            &r.invite_closed,
        ] {
            amounts(&mut w, map);
        }
        w.0
    }

    fn from_bytes(params: Params, bytes: &[u8]) -> Option<State> {
        let mut r = Reader::new(bytes);
        let mut s = State::genesis(params).ok()?;
        if !kcodec::read_globals(&mut s, r.bytes()?) {
            return None;
        }
        s.accounts.clear();
        for _ in 0..r.count_of(36)? {
            s.accounts
                .insert(AccountId(r.arr()?), kcodec::read_account(r.bytes()?)?);
        }
        for _ in 0..r.count_of(36)? {
            s.stakes
                .insert(AccountId(r.arr()?), kcodec::read_stake(r.bytes()?)?);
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
        s.revenue.play_today = read_amounts(&mut r)?;
        s.revenue.play_closed = read_amounts(&mut r)?;
        s.revenue.invite_today = read_amounts(&mut r)?;
        s.revenue.invite_closed = read_amounts(&mut r)?;
        r.done().then_some(s)
    }
}
