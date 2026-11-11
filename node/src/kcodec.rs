//! The byte form of the money kernel's transactions and of its state's leaves.
//!
//! The kernel has no encoding of its own (`docs/build/KERNEL.md`, section 11, row 1), so the node
//! defines one here. Every leaf of the kernel's state is written field by field in the order the
//! kernel declares it; nothing is taken from a debug format.
use crate::codec::{Reader, Writer};
use mine_kernel::{
    state::{Hold, LaneUse, Session, Table, Waiting},
    Account, AccountId, Asset, EmberRule, GameId, Instructions, Lobby, Payee, PlaceHolder, Stake,
    State, TableKind, TxBody,
};

fn asset(w: &mut Writer, a: Asset) {
    w.u8(match a {
        Asset::Mine => 0,
        Asset::Ember => 1,
    });
}

fn read_asset(r: &mut Reader<'_>) -> Option<Asset> {
    match r.u8()? {
        0 => Some(Asset::Mine),
        1 => Some(Asset::Ember),
        _ => None,
    }
}

fn opt_account(w: &mut Writer, a: &Option<AccountId>) {
    match a {
        None => w.u8(0),
        Some(a) => {
            w.u8(1);
            w.fixed(&a.0);
        }
    }
}

fn read_opt_account(r: &mut Reader<'_>) -> Option<Option<AccountId>> {
    match r.u8()? {
        0 => Some(None),
        1 => Some(Some(AccountId(r.arr()?))),
        _ => None,
    }
}

/// A lobby's bytes: its tier and its room.
pub fn lobby(w: &mut Writer, l: &Lobby) {
    w.u8(l.tier);
    w.u64(l.room);
}

/// A lobby from its bytes.
pub fn read_lobby(r: &mut Reader<'_>) -> Option<Lobby> {
    Some(Lobby {
        tier: r.u8()?,
        room: r.u64()?,
    })
}

fn instructions(w: &mut Writer, i: &Instructions) {
    w.u16(i.mining_stake_bps);
    w.u16(i.mining_swap_bps);
    w.u16(i.win_stake_bps);
    w.u16(i.win_swap_bps);
    w.u16(i.win_send_bps);
    opt_account(w, &i.win_send_to);
    w.u8(match i.embers {
        EmberRule::Hold => 0,
        EmberRule::Swap => 1,
        EmberRule::SwapAt => 2,
    });
    w.bool(i.embers_then_stake);
    w.u128(i.embers_level);
    w.u8(i.stake_months);
}

fn read_instructions(r: &mut Reader<'_>) -> Option<Instructions> {
    Some(Instructions {
        mining_stake_bps: r.u16()?,
        mining_swap_bps: r.u16()?,
        win_stake_bps: r.u16()?,
        win_swap_bps: r.u16()?,
        win_send_bps: r.u16()?,
        win_send_to: read_opt_account(r)?,
        embers: match r.u8()? {
            0 => EmberRule::Hold,
            1 => EmberRule::Swap,
            2 => EmberRule::SwapAt,
            _ => return None,
        },
        embers_then_stake: r.bool()?,
        embers_level: r.u128()?,
        stake_months: r.u8()?,
    })
}

/// A kernel transaction's body as bytes.
pub fn tx_body(w: &mut Writer, body: &TxBody) {
    match body {
        TxBody::Transfer {
            to,
            asset: a,
            amount,
            tag,
        } => {
            w.u8(0);
            w.fixed(&to.0);
            asset(w, *a);
            w.u128(*amount);
            w.u64(*tag);
        }
        TxBody::Invite { to, amount } => {
            w.u8(1);
            w.fixed(&to.0);
            w.u128(*amount);
        }
        TxBody::FaucetGrant { to, daily } => {
            w.u8(2);
            w.fixed(&to.0);
            w.bool(*daily);
        }
        TxBody::Enter { lobby: l } => {
            w.u8(3);
            lobby(w, l);
        }
        TxBody::Leave { lobby: l } => {
            w.u8(4);
            lobby(w, l);
        }
        TxBody::Delegate {
            key,
            budget,
            expires_epoch,
            agent_bps,
        } => {
            w.u8(5);
            w.fixed(&key.0);
            w.u128(*budget);
            w.u64(*expires_epoch);
            w.u16(*agent_bps);
        }
        TxBody::Revoke { key } => {
            w.u8(6);
            w.fixed(&key.0);
        }
        TxBody::Stake { amount, months } => {
            w.u8(7);
            w.u128(*amount);
            w.u8(*months);
        }
        TxBody::Unstake { amount } => {
            w.u8(8);
            w.u128(*amount);
        }
        TxBody::ChooseTerm { months } => {
            w.u8(9);
            w.u8(*months);
        }
        TxBody::ExtendLock { months } => {
            w.u8(10);
            w.u8(*months);
        }
        TxBody::Swap {
            sell,
            amount,
            min_out,
        } => {
            w.u8(11);
            asset(w, *sell);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::SetWaiting {
            sell,
            amount,
            min_out,
            then_stake,
        } => {
            w.u8(12);
            asset(w, *sell);
            w.u128(*amount);
            w.u128(*min_out);
            w.bool(*then_stake);
        }
        TxBody::CancelWaiting => w.u8(13),
        TxBody::Instruct(i) => {
            w.u8(14);
            instructions(w, i);
        }
    }
}

/// A kernel transaction's body from its bytes.
pub fn read_tx_body(r: &mut Reader<'_>) -> Option<TxBody> {
    Some(match r.u8()? {
        0 => TxBody::Transfer {
            to: AccountId(r.arr()?),
            asset: read_asset(r)?,
            amount: r.u128()?,
            tag: r.u64()?,
        },
        1 => TxBody::Invite {
            to: AccountId(r.arr()?),
            amount: r.u128()?,
        },
        2 => TxBody::FaucetGrant {
            to: AccountId(r.arr()?),
            daily: r.bool()?,
        },
        3 => TxBody::Enter {
            lobby: read_lobby(r)?,
        },
        4 => TxBody::Leave {
            lobby: read_lobby(r)?,
        },
        5 => TxBody::Delegate {
            key: AccountId(r.arr()?),
            budget: r.u128()?,
            expires_epoch: r.u64()?,
            agent_bps: r.u16()?,
        },
        6 => TxBody::Revoke {
            key: AccountId(r.arr()?),
        },
        7 => TxBody::Stake {
            amount: r.u128()?,
            months: r.u8()?,
        },
        8 => TxBody::Unstake { amount: r.u128()? },
        9 => TxBody::ChooseTerm { months: r.u8()? },
        10 => TxBody::ExtendLock { months: r.u8()? },
        11 => TxBody::Swap {
            sell: read_asset(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        12 => TxBody::SetWaiting {
            sell: read_asset(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
            then_stake: r.bool()?,
        },
        13 => TxBody::CancelWaiting,
        14 => TxBody::Instruct(read_instructions(r)?),
        _ => return None,
    })
}

fn payee(w: &mut Writer, p: &Payee) {
    match p {
        Payee::Account(a) => {
            w.u8(0);
            w.fixed(&a.0);
        }
        Payee::Bots => w.u8(1),
        Payee::Session(a) => {
            w.u8(2);
            w.fixed(&a.0);
        }
        Payee::Mandate(a) => {
            w.u8(3);
            w.fixed(&a.0);
        }
    }
}

/// An account's leaf.
pub fn account(a: &Account) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(a.nonce);
    w.u128(a.mine);
    w.u128(a.bound);
    w.u128(a.embers);
    w.u128(a.credits);
    opt_account(&mut w, &a.inviter);
    w.u64(a.born_day);
    w.bool(a.granted);
    w.u64(a.light_day);
    instructions(&mut w, &a.instructions);
    let LaneUse {
        general_epoch,
        general,
        enter_minute,
        enters,
        leave_window,
        leaves,
    } = a.lane;
    w.u64(general_epoch);
    w.u32(general);
    w.u64(enter_minute);
    w.u32(enters);
    w.u64(leave_window);
    w.u32(leaves);
    w.0
}

/// What a client reads from an account's leaf: its nonce, MINE, bound MINE, Embers and rake
/// credits. The leaf holds more; these are its first five fields.
pub fn read_account_head(leaf: &[u8]) -> Option<(u64, u128, u128, u128, u128)> {
    let mut r = Reader::new(leaf);
    Some((r.u64()?, r.u128()?, r.u128()?, r.u128()?, r.u128()?))
}

/// A stake's leaf.
pub fn stake(s: &Stake) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(s.staked);
    w.u128(s.leaving);
    w.u64(s.leave_day);
    w.u8(s.months);
    w.u64(s.lock_end_day);
    w.0
}

/// A held buy-in's leaf.
pub fn hold(h: &Hold) -> Vec<u8> {
    let mut w = Writer::default();
    payee(&mut w, &h.payee);
    w.u128(h.amount);
    w.u128(h.bound);
    w.0
}

/// A seated table's leaf, as the kernel holds it: its pool and who is paid.
pub fn table(t: &Table) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(t.game.0);
    lobby(&mut w, &t.lobby);
    w.u8(match t.kind {
        TableKind::Lowest => 0,
        TableKind::Batched => 1,
        TableKind::Room => 2,
    });
    w.u128(t.buy_in);
    w.count(t.seats.len());
    for seat in &t.seats {
        w.fixed(&seat.key.0);
        payee(&mut w, &seat.payee);
        w.u128(seat.bound);
    }
    w.u128(t.pool);
    w.u64(t.opened_ms);
    w.0
}

/// A delegation's leaf.
pub fn session(s: &Session) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&s.owner.0);
    w.u128(s.escrow);
    w.u128(s.funded);
    w.u64(s.expires_epoch);
    w.u16(s.agent_bps);
    w.u32(s.open);
    w.0
}

/// A waiting swap's leaf.
pub fn waiting(x: &Waiting) -> Vec<u8> {
    let mut w = Writer::default();
    asset(&mut w, x.sell);
    w.u128(x.amount);
    w.u128(x.min_out);
    w.bool(x.then_stake);
    w.u128(x.price_key);
    w.0
}

/// Everything in the kernel's state that is not kept by key: the clock, the supply, the
/// rule-bound accounts, the latches, the pool, the bank, the day's sums and the places. The two
/// indexes of waiting swaps are left out: they are a function of the waiting swaps, which have
/// leaves of their own. The block's batch is empty between blocks.
pub fn globals(s: &State) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(s.height);
    w.u64(s.time_ms);
    w.u64(s.epoch);
    w.u64(s.day);
    for v in [
        s.supply.genesis,
        s.supply.mined,
        s.supply.treasury_credit,
        s.supply.burned,
        s.supply.embers,
        s.supply.embers_destroyed,
    ] {
        w.u128(v);
    }
    for v in s.rule {
        w.u128(v);
    }
    w.u64(s.mining.next_epoch);
    w.u32(s.mining.fleet_low_epochs);
    w.bool(s.mining.fleet_stopped);
    w.bool(s.opened.faucet);
    w.u64(s.opened.tables_day);
    w.bool(s.opened.staking);
    w.u32(s.budgets.first_grants);
    w.u32(s.budgets.lights);
    w.u128(s.budgets.bots_spent);
    w.u128(s.budgets.bots_back);
    w.u64(s.next_table);
    w.count(s.suspended.len());
    for GameId(g) in &s.suspended {
        w.u32(*g);
    }
    w.u128(s.pool.embers);
    w.u128(s.pool.mine);
    w.u128(s.bank.embers);
    w.u128(s.bank.mine);
    w.bool(s.bank.busy);
    w.u64(s.bank.traded_epoch);
    w.u128(s.incentives);
    let r = &s.revenue;
    for v in [
        r.mine_today,
        r.embers_today,
        r.mine_closed,
        r.embers_closed,
        r.price_mine_today,
        r.price_embers_today,
        r.price_mine_closed,
        r.price_embers_closed,
    ] {
        w.u128(v);
    }
    w.bool(r.pending);
    w.u64(r.pay_epoch);
    w.u64(s.ending.announced);
    w.bool(s.ending.done);
    w.u64(s.ending.crossing_day);
    w.count(s.places.len());
    for place in &s.places {
        match place {
            PlaceHolder::Empty => w.u8(0),
            PlaceHolder::Project => w.u8(1),
            PlaceHolder::Outsider(a) => {
                w.u8(2);
                w.fixed(&a.0);
            }
        }
    }
    w.count(s.barred.len());
    for a in &s.barred {
        w.fixed(&a.0);
    }
    w.count(s.batch.len());
    w.0
}
