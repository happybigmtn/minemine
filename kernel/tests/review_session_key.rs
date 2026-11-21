//! Adversarial probes of the session key's house spending and the hourly limit's give-back
//! (`docs/build/reviews/session-key.md`; HANDOFF section 7, items 6 and 7): what a raise of an
//! open round counts against, across days, terms and the passkey ceiling; and what a book or a
//! shared round that comes back whole gives the hour's A2 count back, across hours.

mod common;

use common::*;
use mine_kernel::house;
use mine_kernel::keys::{EVERY_SCOPE, PLAY};
use mine_kernel::{
    AccountId, Amount, Authority, Effect, GameId, Item, KeyGrant, Owner, Params, Refusal,
    SessionKey, TableInput, Tx, TxBody, MINE,
};

const DAY_BLOCKS: u64 = 10;
const ROULETTE: GameId = GameId(100);

fn k(n: u8) -> AccountId {
    mine_kernel::testkit::id(60 + n)
}

fn params() -> Params {
    let mut p = settled();
    p.key_day_blocks = DAY_BLOCKS;
    p.key_life_blocks = 1_000;
    p
}

/// Tables open, and accounts 1 to 8 with 250 MINE each.
fn chain() -> Chain {
    let mut c = Chain::new(params());
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    c
}

fn grant(key: AccountId, scope: u8, limit: Amount, tips: Amount, expires: u64) -> TxBody {
    TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key,
            scope,
            limit,
            tips,
            expires,
        },
    }
}

fn live(c: &Chain, account: AccountId, key: AccountId) -> SessionKey {
    *c.s.keys
        .get(&account)
        .and_then(|ring| ring.get(&key))
        .expect("the account has the key")
}

/// A transaction for `account` signed by session `key`, with the key's nonce as the state has it.
fn by_key(c: &Chain, account: AccountId, key: AccountId, body: TxBody) -> Item {
    Item::Session {
        key,
        tx: Tx {
            signer: account,
            nonce: live(c, account, key).nonce,
            body,
        },
    }
}

/// The account's own key through the owner's form, as `rules_owners.rs` signs it.
fn by_owner(c: &Chain, account: AccountId, (by, home): (Owner, AccountId), body: TxBody) -> Item {
    Item::Owner {
        by,
        home,
        tx: Tx {
            signer: account,
            nonce: c.nonce_of(account),
            body,
        },
    }
}

/// A passkey that names `account` by itself.
fn passkey_of(account: AccountId) -> (Owner, AccountId) {
    let mut key = [account.0[0].wrapping_add(80); 33];
    key[0] = 2;
    (Owner::Passkey(key), account)
}

/// All the MINE in an account's own record.
fn held(c: &Chain, account: AccountId) -> Amount {
    let a = &c.s.accounts[&account];
    a.mine + a.bound
}

/// Empty blocks until the next block is the first of a key's day.
fn to_day_start(c: &mut Chain) {
    while !(c.s.height + 1).is_multiple_of(DAY_BLOCKS) {
        c.block(vec![]);
    }
}

fn spent(c: &Chain, account: AccountId, key: AccountId) -> Amount {
    live(c, account, key).spent
}

/// A book of `stake` that may grow to `most_stake` and win at most `max_profit`.
fn book(round: u64, stake: Amount, most_stake: Amount, max_profit: Amount) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake,
        max_profit,
        cost: stake / 100,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    }
}

fn raise(round: u64, amount: Amount, key: Option<AccountId>) -> Item {
    Item::Table(TableInput::HouseRaise { round, amount, key })
}

#[test]
fn a_session_keys_raise_counts_against_its_day_and_terms_when_it_is_made() {
    let mut c = chain();
    to_day_start(&mut c);
    // 15 MINE a day: a book of 10, then raises of 5 and no more.
    let body = grant(k(1), PLAY, 15 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    let before = held(&c, u(1));
    c.block(vec![by_key(
        &c,
        u(1),
        k(1),
        book(0, 10 * MINE, 25 * MINE, 15 * MINE),
    )]);
    assert_eq!(spent(&c, u(1), k(1)), 10 * MINE);
    // A raise of 5 takes the day to its limit; one more unit is refused, and nothing of it counts.
    c.ok(vec![raise(0, 5 * MINE, Some(k(1)))]);
    assert_eq!(spent(&c, u(1), k(1)), 15 * MINE);
    assert_eq!(c.s.house_rounds[&0].stake, 15 * MINE);
    let effects = c.block(vec![raise(0, MINE, Some(k(1)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );
    assert_eq!(spent(&c, u(1), k(1)), 15 * MINE);
    assert_eq!(c.s.house_rounds[&0].stake, 15 * MINE);
    // The account's own signature adds the same stake and counts against no key.
    c.ok(vec![raise(0, 5 * MINE, None)]);
    assert_eq!(c.s.house_rounds[&0].stake, 20 * MINE);
    assert_eq!(spent(&c, u(1), k(1)), 15 * MINE);
    assert_eq!(held(&c, u(1)), before - 20 * MINE);
    // The key's day is spent: the raise is refused by the key's limit before the round's own
    // stake rule is even reached (20 + 5 would pass most_stake; the limit refuses first), and
    // nothing is counted or locked.
    let effects = c.block(vec![raise(0, 5 * MINE, Some(k(1)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );
    assert_eq!(spent(&c, u(1), k(1)), 15 * MINE);
    assert_eq!(c.s.house_rounds[&0].stake, 20 * MINE);
}

#[test]
fn a_raise_counts_against_the_day_and_terms_as_they_stand_at_the_raise() {
    let mut c = chain();
    to_day_start(&mut c);
    // A book opened on the last day of the key's terms: its stake filled the day's limit.
    let body = grant(k(1), PLAY, 10 * MINE, 0, c.s.height + DAY_BLOCKS - 1);
    c.run(u(1), body);
    c.block(vec![by_key(
        &c,
        u(1),
        k(1),
        book(0, 10 * MINE, 30 * MINE, 20 * MINE),
    )]);
    assert_eq!(spent(&c, u(1), k(1)), 10 * MINE);
    // The key has expired: it signs nothing, so no raise names it.
    while c.s.height <= live(&c, u(1), k(1)).expires {
        c.block(vec![]);
    }
    // The account's own signature still raises, counted nowhere.
    c.ok(vec![raise(0, 10 * MINE, None)]);
    assert_eq!(c.s.house_rounds[&0].stake, 20 * MINE);

    // New terms mid-round: a book of 8 under a limit of 10, re-granted to a limit of 12, then a
    // raise of 4 fits the new terms and not the old.
    let mut c = chain();
    to_day_start(&mut c);
    let body = grant(k(1), PLAY, 10 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    c.block(vec![by_key(
        &c,
        u(1),
        k(1),
        book(0, 8 * MINE, 30 * MINE, 20 * MINE),
    )]);
    let body = grant(k(1), PLAY, 12 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    c.ok(vec![raise(0, 4 * MINE, Some(k(1)))]);
    assert_eq!(spent(&c, u(1), k(1)), 12 * MINE);
    // Lowered to 11, the next unit is refused though the book could take it.
    let body = grant(k(1), PLAY, 11 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    let effects = c.block(vec![raise(0, MINE, Some(k(1)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );
    // The next day the count begins again: the book's earlier stake and raises are not owed.
    to_day_start(&mut c);
    c.ok(vec![raise(0, 10 * MINE, Some(k(1)))]);
    assert_eq!(spent(&c, u(1), k(1)), 10 * MINE);
    assert_eq!(c.s.house_rounds[&0].stake, 22 * MINE);
}

#[test]
fn a_raise_by_a_key_that_is_not_the_round_accounts_is_refused() {
    let mut c = chain();
    to_day_start(&mut c);
    let body = grant(k(1), PLAY, 100 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    c.block(vec![by_key(
        &c,
        u(1),
        k(1),
        book(0, 10 * MINE, 30 * MINE, 20 * MINE),
    )]);
    // A session key of another account is nobody's in this account's ring.
    let body = grant(k(2), PLAY, 100 * MINE, 0, c.s.height + 500);
    c.run(u(2), body);
    let effects = c.block(vec![raise(0, MINE, Some(k(2)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::NoSuchKey
        }]
    );
    // A key that is not a session key at all is refused the same way.
    let effects = c.block(vec![raise(0, MINE, Some(k(9)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::NoSuchKey
        }]
    );
    // No round at all.
    let effects = c.block(vec![raise(9, MINE, Some(k(1)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::HouseRound
        }]
    );
}

#[test]
fn a_prompted_keys_raise_is_held_to_the_account_ceiling_with_its_books() {
    let mut p = params();
    p.prompt_limit_buy_ins = 100;
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    to_day_start(&mut c);
    let who = u(3);
    let me = passkey_of(who);
    // The ceiling: the lowest buy-in (1 MINE) times 100 = 100 MINE. A book of 60 and a raise of
    // 40 fill it; the account's prompted count, not only the key's own limit, is the bound.
    let limit =
        c.s.buy_in(0).expect("a lowest tier") * Amount::from(c.s.params.prompt_limit_buy_ins);
    let body = grant(k(1), EVERY_SCOPE, limit, 0, c.s.height + 50);
    c.block(vec![by_owner(&c, who, me, body)]);
    let item = by_key(&c, who, k(1), book(0, 60 * MINE, 120 * MINE, 60 * MINE));
    c.ok(vec![item]);
    assert_eq!(spent(&c, who, k(1)), 60 * MINE);
    c.ok(vec![raise(0, 40 * MINE, Some(k(1)))]);
    assert_eq!(spent(&c, who, k(1)), 100 * MINE);
    assert_eq!(
        c.s.keys[&who].prompted.spent,
        100 * MINE,
        "the account's prompted count moved with the key's"
    );
    let effects = c.block(vec![raise(0, MINE, Some(k(1)))]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );
    // A second passkey-granted key begins at nothing of its own and still finds the account's
    // day spent to the ceiling.
    let body = grant(k(2), EVERY_SCOPE, limit, 0, c.s.height + 50);
    c.block(vec![by_owner(&c, who, me, body)]);
    let item = by_key(&c, who, k(2), book(1, MINE, MINE, MINE));
    let effects = c.block(vec![item]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::OverLimit
        }]
    );
}

// ---- The hourly limit's give-back (item 7) ----

/// A book of shared round 0 in a draw of three outcomes.
fn join(round: u64, stake: Amount, max_profit: Amount, returns: [Amount; 3]) -> TxBody {
    TxBody::HouseBet {
        hand: None,
        round,
        game: ROULETTE,
        stake,
        most_stake: stake,
        max_profit,
        cost: stake / 100,
        cost_frac: 0,
        long: false,
        shared: Some(0),
        returns: returns.to_vec(),
        feed: 0,
    }
}

fn give_back(round: u64) -> Item {
    Item::Table(TableInput::HouseReturn { round })
}

fn house_chain() -> Chain {
    let mut p = settled();
    p.house.allocation = 1_000_000 * MINE;
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=4).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    c
}

#[test]
fn a_shared_round_mixed_over_two_hours_gives_back_the_current_hours_growth() {
    let mut c = house_chain();
    // Hour H: a pocket of 350 opens shared round 0.
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    assert_eq!(c.s.house.hour_profit, 350 * MINE);
    let hour = c.s.house.hour;
    // The hour turns; a second pocket grows the round's exposure by another 350, counted in
    // the new hour only.
    c.after(3_600_000, vec![]);
    assert_ne!(
        house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms),
        hour
    );
    c.run(u(2), join(1, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    assert_eq!(c.s.house_shared[&0].exposure, 700 * MINE);
    assert_eq!(
        c.s.house.hour_profit,
        350 * MINE,
        "only the new hour's growth counts"
    );
    let table = c.s.house_tables[&ROULETTE];
    assert_eq!(table.hour_profit, 350 * MINE);
    // Given back whole in the new hour: exactly the new hour's growth comes back, at the table
    // and across the casino. The first hour's count died with its hour.
    c.ok(vec![give_back(0)]);
    assert!(c.s.house_rounds.is_empty());
    assert!(c.s.house_shared.is_empty());
    assert_eq!(c.s.house.hour_profit, 0);
    assert_eq!(
        c.s.house_tables.get(&ROULETTE).map_or(0, |t| t.hour_profit),
        0
    );
}

#[test]
fn a_shared_round_given_back_in_a_later_hour_leaves_only_a_dead_count() {
    let mut c = house_chain();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    assert_eq!(c.s.house.hour_profit, 350 * MINE);
    let hour = c.s.house.hour;
    // Two hours pass with no book joining: the gap's sweep gives the round back whole before
    // any explicit return could. The stored count keeps its old hour and is dead to admission
    // (`in_hour`), and the give-back has nothing live to refund.
    let effects = c.after(7_200_000, vec![]);
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::HouseReturned { round: 0, .. })));
    let now = house::hour_at(c.s.params.genesis_ms, c.s.params.house.hour_ms, c.s.time_ms);
    assert!(now > hour + 1);
    assert!(c.s.house_rounds.is_empty());
    assert!(c.s.house_shared.is_empty());
    // The stale figure is still stored under the old hour; the next bet in the live hour resets
    // both counters to its own growth alone, so nothing of the round still counts.
    assert_eq!(c.s.house.hour, hour);
    c.run(u(2), book(1, 10 * MINE, 25 * MINE, 15 * MINE));
    assert_eq!(c.s.house.hour, now);
    assert_eq!(
        c.s.house.hour_profit,
        15 * MINE,
        "the new book's growth alone; the dead 350 counts nowhere"
    );
}

#[test]
fn a_hedging_join_in_a_new_hour_leaves_the_rounds_hour_count_at_nothing() {
    let mut c = house_chain();
    c.run(u(1), join(0, 10 * MINE, 350 * MINE, [360 * MINE, 0, 0]));
    c.after(3_600_000, vec![]);
    // Red against the pocket: the round's exposure does not grow, so the new hour counts
    // nothing for it; the give-back returns nothing to the hour either.
    c.run(u(2), join(1, 100 * MINE, 100 * MINE, [0, 200 * MINE, 0]));
    assert_eq!(c.s.house_shared[&0].exposure, 350 * MINE);
    assert_eq!(c.s.house.hour_profit, 0);
    c.ok(vec![give_back(0)]);
    assert_eq!(c.s.house.hour_profit, 0);
}
