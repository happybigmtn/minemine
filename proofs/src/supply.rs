//! Invariant 1 of GDD 10.7, conservation of supply, on the real `apply`.
//!
//! The statement: if MINE in existence equals what the mint rule issued less what was burned
//! before a block, it does after, and the block is applied without a sum overflowing or a
//! difference falling below zero. `total_mine` and `issued_mine` are the kernel's own, the ones
//! its debug builds and property tests use.
//!
//! These harnesses run `mine_kernel::apply_in_place` itself, on a block as the node builds one.
//! Under `cfg(kani)` the kernel's state sits on its fixed store
//! (`mine_kernel::store::fixed`). Over the standard library's B-tree, and over a sorted vector,
//! none finished (`docs/build/PROOF-TRIAL.md`, day 0 and section 8).
//!
//! **Only the first is proven.** `supply_is_conserved_by_an_empty_block` is checked in under a
//! minute. Every harness below it carries one item, and the checker did not finish any that was
//! run: `README.md` has the record. They are kept because they state what is to be proven.
//!
//! Every harness replaces the kernel's one multiply-then-divide, `num::mul_div`, by a model that
//! returns any value a rounded-down ratio could take (`model.rs`): a 128-bit divider is beyond
//! the solver, and with it in place the first of these harnesses was stopped at 21 GB. So what is
//! proven holds whatever the rounding of a ratio is; that `mul_div` computes the exact ratio is
//! held by the kernel's tests against a second implementation, and is not proven.
//!
//! No harness has more than four accounts: the fixed store holds four and stops at a fifth.
//!
//! In each harness every amount is arbitrary. What is fixed is the shape: which accounts exist,
//! which one item the block carries, and the block's time, which is a constant so that the clock
//! (the epoch, the day and the day's rules) is not explored. `README.md` records what each proved
//! and what that cost.

use mine_kernel::invariants::{issued_mine, total_mine};
use mine_kernel::state::{Seat, Share, Table};
use mine_kernel::*;

use crate::ALL_MINE;

fn id(n: u8) -> AccountId {
    AccountId([n; 32])
}

/// The smallest chain: a treasury, a faucet operator, one tier, one place.
pub fn small() -> State {
    let keys = ProjectKeys {
        treasury: id(100),
        faucet_operator: id(101),
        bots: vec![],
        fleet: vec![],
    };
    let mut params = Params::settled(keys, 0);
    params.tiers = vec![MINE];
    params.target_places = 1;
    State::genesis(params).unwrap()
}

/// Any amount of MINE that can exist.
fn any_mine() -> u128 {
    let amount: u128 = kani::any();
    kani::assume(amount <= ALL_MINE / 8);
    amount
}

/// Counts `amount` more MINE as issued by the mint rule: half mined, half the treasury's credit.
fn issue(s: &mut State, amount: u128) {
    s.supply.mined += amount - amount / 2;
    s.supply.treasury_credit += amount / 2;
}

/// An account holding any ordinary MINE, issued for.
fn holder(s: &mut State, n: u8) {
    let mine = any_mine();
    s.accounts.insert(
        id(n),
        Account {
            mine,
            ..Account::default()
        },
    );
    issue(s, mine);
}

/// Applies one block carrying one item, at `time_ms`, and checks conservation around it.
fn conserved_by(mut s: State, time_ms: u64, items: Vec<Item>) {
    assert!(total_mine(&s) == issued_mine(&s));
    let block = BlockInputs {
        height: 1,
        time_ms,
        beacon: None,
        seed: [0; 32],
        items,
    };
    let _effects = apply_in_place(&mut s, &block);
    assert!(total_mine(&s) == issued_mine(&s));
    assert!(s.height == 1);
}

fn tx(signer: AccountId, body: TxBody) -> Vec<Item> {
    vec![Item::Tx(Tx {
        signer,
        nonce: 0,
        body,
    })]
}

/// The frame around any item: a block with no items, with the treasury holding any amount.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_an_empty_block() {
    let mut s = small();
    let held = any_mine();
    s.accounts.get_mut(&id(100)).unwrap().mine = held;
    issue(&mut s, held);
    conserved_by(s, 0, vec![]);
}

/// A transfer of any amount, from an account holding any amount, to an account that does not
/// exist: supply is conserved whether the transfer is carried out or refused.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_transfer() {
    let mut s = small();
    let held = any_mine();
    s.accounts.get_mut(&id(100)).unwrap().mine = held;
    issue(&mut s, held);
    let amount: u128 = kani::any();
    conserved_by(
        s,
        0,
        tx(
            id(100),
            TxBody::Transfer {
                to: id(7),
                asset: Asset::Mine,
                amount,
                tag: 0,
            },
        ),
    );
}

/// A transfer of any amount between two accounts holding any amounts, in either direction, or
/// from either to a third that does not exist, or to itself. With the faucet's operator, which
/// the smallest chain also has, that fills the fixed store's four slots.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_transfer_between_two_accounts_or_to_a_third() {
    let mut s = small();
    let held = any_mine();
    s.accounts.get_mut(&id(100)).unwrap().mine = held;
    issue(&mut s, held);
    holder(&mut s, 1);
    let from: u8 = kani::any();
    let to: u8 = kani::any();
    kani::assume(from == 1 || from == 100);
    kani::assume(to == 1 || to == 100 || to == 3);
    let amount: u128 = kani::any();
    conserved_by(
        s,
        0,
        tx(
            id(from),
            TxBody::Transfer {
                to: id(to),
                asset: Asset::Mine,
                amount,
                tag: 0,
            },
        ),
    );
}

/// An invite of any amount to an account that does not exist, or to one that does.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_an_invite() {
    let mut s = small();
    holder(&mut s, 1);
    let to: u8 = kani::any();
    kani::assume(to == 100 || to == 3);
    let amount: u128 = kani::any();
    conserved_by(s, 0, tx(id(1), TxBody::Invite { to: id(to), amount }));
}

/// A stake of any amount from an account holding any ordinary MINE and any mined MINE, checked
/// and not: the stake takes mined MINE first and remembers it.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_stake() {
    let mut s = small();
    s.opened.staking = true;
    let (mine, mined, fresh) = (any_mine(), any_mine(), any_mine());
    s.accounts.insert(
        id(1),
        Account {
            mine,
            mined,
            fresh,
            checked: fresh,
            open_shares: 1,
            ..Account::default()
        },
    );
    s.shares.insert(
        (0, id(1)),
        Share {
            minutes: 1,
            landed: fresh,
            ..Share::default()
        },
    );
    s.supply.unchecked = fresh;
    issue(&mut s, mine + mined);
    let amount: u128 = kani::any();
    conserved_by(s, 0, tx(id(1), TxBody::Stake { amount, months: 0 }));
}

/// Entering the lowest tier's public lobby from an account holding any amounts of each kind of
/// MINE, with any amount already in play unchecked and any amount checked.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_entering_a_lobby() {
    let mut s = small();
    s.opened.tables_day = 1;
    let (mine, bound, mined, fresh) = (any_mine(), any_mine(), any_mine(), any_mine());
    let (checked, in_play) = (any_mine(), any_mine());
    kani::assume(in_play <= checked);
    s.accounts.insert(
        id(1),
        Account {
            mine,
            bound,
            mined,
            fresh,
            checked,
            in_play,
            open_shares: 1,
            ..Account::default()
        },
    );
    s.shares.insert(
        (0, id(1)),
        Share {
            minutes: 1,
            landed: fresh,
            ..Share::default()
        },
    );
    s.supply.unchecked = fresh;
    issue(&mut s, mine + bound + mined);
    let room: u64 = kani::any();
    kani::assume(room <= 1);
    conserved_by(
        s,
        0,
        tx(
            id(1),
            TxBody::Enter {
                lobby: Lobby { tier: 0, room },
            },
        ),
    );
}

/// A minute's shares landing for two accounts: one that has passed a check and owes any debt,
/// and one that has not. Two minutes into the first hour.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_minute_landing() {
    let mut s = small();
    let (checked, debt) = (any_mine(), any_mine());
    kani::assume(checked > 0);
    s.accounts.insert(
        id(1),
        Account {
            checked,
            debt,
            ..Account::default()
        },
    );
    s.supply.owed = debt;
    // The MINE that got away exists somewhere: in the treasury's account.
    s.accounts.get_mut(&id(100)).unwrap().mine = debt;
    conserved_by(
        s,
        120_000,
        vec![Item::Minute(MinuteShares {
            epoch: 0,
            minute: 0,
            accounts: vec![id(1), id(2)],
        })],
    );
}

/// An hour voided by its check, for an account holding any unchecked and any checked mined
/// MINE, any winnings kept that hour, any amount kept back against any debt: what landed is
/// taken back, and what cannot be is owed.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_voided_hour() {
    let mut s = small();
    let (landed, withheld, held) = (any_mine(), any_mine(), any_mine());
    let (fresh, mined, debt, in_play, checked) =
        (any_mine(), any_mine(), any_mine(), any_mine(), any_mine());
    kani::assume(fresh <= landed && in_play <= checked && landed > 0);
    s.accounts.insert(
        id(1),
        Account {
            fresh,
            mined,
            debt,
            in_play,
            checked,
            open_shares: 1,
            ..Account::default()
        },
    );
    s.shares.insert(
        (0, id(1)),
        Share {
            minutes: 1,
            landed,
            waiting: 0,
            withheld,
            held,
            first: 0,
            earliest: 0,
        },
    );
    s.supply.unchecked = landed;
    s.supply.owed = debt + withheld;
    // What landed and is not in the account, and what is owed, exists in another account.
    s.accounts.get_mut(&id(100)).unwrap().mine = (landed - fresh) + debt + withheld;
    issue(&mut s, mined + held);
    // Three hours on, the hour can be made final. Nobody passed.
    conserved_by(
        s,
        3 * 3_600_000,
        vec![Item::Check(HourCheck {
            epoch: 0,
            passed: vec![],
        })],
    );
}

/// A table of two seats paid by any division: accepted or refused, every unit of the pool is
/// paid, burned, or sent to places and to stakers, and nothing else moves.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_table_paid() {
    let mut s = small();
    holder(&mut s, 1);
    holder(&mut s, 2);
    let seat = |n: u8| Seat {
        key: id(n),
        payee: Payee::Account(id(n)),
        bound: 0,
        mined: 0,
        fresh: 0,
    };
    s.tables.insert(
        TableId(0),
        Table {
            game: GameId(1),
            lobby: Lobby { tier: 1, room: 0 },
            kind: TableKind::Batched,
            buy_in: MINE,
            seats: vec![seat(1), seat(2)],
            pool: 2 * MINE,
            opened_ms: 0,
        },
    );
    issue(&mut s, 2 * MINE);
    let split: [u128; 2] = kani::any();
    conserved_by(
        s,
        0,
        vec![Item::Table(TableInput::Settle {
            table: TableId(0),
            split: split.to_vec(),
        })],
    );
}

/// What the store beneath the state costs the checker, with no rule in it: two accounts and one
/// sum. Over the fixed store this is checked in three seconds. Over a vector of entries, which
/// the sorted store is, it ran the checker out of 47 GB (`docs/build/PROOF-TRIAL.md`, section 8).
#[kani::proof]
#[kani::unwind(6)]
fn two_accounts_in_the_store_sum_to_what_they_hold() {
    let mut map: mine_kernel::store::Map<AccountId, Account> = mine_kernel::store::Map::new();
    map.insert(id(2), Account::default());
    map.insert(id(1), Account::default());
    let held = any_mine();
    map.get_mut(&id(2)).unwrap().mine = held;
    let mut total = 0u128;
    for (_, account) in &map {
        total += account.mine;
    }
    assert!(total == held);
    assert!(map.len() == 2);
}

/// A ring holding one session key on any terms, for the holder `id(1)` (`mine_kernel::keys`).
fn ring(s: &mut State) -> AccountId {
    let key = id(2);
    s.keys.insert(
        id(1),
        mine_kernel::KeyRing {
            authoriser: mine_kernel::Authoriser::AccountKey,
            floor: 0,
            keys: vec![mine_kernel::SessionKey {
                key,
                scope: kani::any(),
                limit: kani::any(),
                tips: kani::any(),
                expires: kani::any(),
                nonce: 0,
                day: 0,
                spent: kani::any(),
                tipped: kani::any(),
                general_epoch: 0,
                general: 0,
                prompted: kani::any(),
            }],
            prompted: Default::default(),
            spare_epoch: 0,
            spare: 0,
        },
    );
    key
}

/// A transfer of any amount signed by a session key on any terms, with anything already
/// counted against them: supply is conserved whether the key's scope, its limit, its tip
/// allowance and its expiry let the transfer through or refuse it. A session key holds no
/// MINE, so the statement of conservation has no new place to count.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_a_session_keys_transfer() {
    let mut s = small();
    holder(&mut s, 1);
    let key = ring(&mut s);
    let amount: u128 = kani::any();
    conserved_by(
        s,
        0,
        vec![Item::Session {
            key,
            tx: Tx {
                signer: id(1),
                nonce: 0,
                body: TxBody::Transfer {
                    to: id(7),
                    asset: Asset::Mine,
                    amount,
                    tag: 0,
                },
            },
        }],
    );
}

/// An authorisation of any key on any terms, and a revocation, by the account's own key or by
/// a session key: no MINE moves.
#[kani::proof]
#[kani::stub(mine_kernel::num::mul_div, crate::model::ratio)]
#[kani::stub(mine_kernel::num::checked_mul_div, crate::model::checked_ratio)]
#[kani::unwind(11)]
fn supply_is_conserved_by_authorising_and_revoking_a_session_key() {
    let mut s = small();
    holder(&mut s, 1);
    let key = ring(&mut s);
    let named: u8 = kani::any();
    kani::assume(named == 1 || named == 2 || named == 3);
    let body = if kani::any() {
        TxBody::Authorise {
            by: mine_kernel::Authority::AccountKey,
            grant: mine_kernel::KeyGrant {
                key: id(named),
                scope: kani::any(),
                limit: kani::any(),
                tips: kani::any(),
                expires: kani::any(),
            },
        }
    } else {
        TxBody::RevokeKey {
            by: mine_kernel::Authority::AccountKey,
            key: id(named),
        }
    };
    let tx = Tx {
        signer: id(1),
        nonce: 0,
        body,
    };
    let item = if kani::any() {
        Item::Tx(tx)
    } else {
        Item::Session { key, tx }
    };
    conserved_by(s, 0, vec![item]);
}
