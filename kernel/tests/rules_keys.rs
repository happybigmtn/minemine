//! Session keys (GDD 11, "Keys"; `docs/build/KEYS.md`), one rule a test: who may add and remove
//! one, what one may sign, every refusal and every boundary.

mod common;

use common::*;
use mine_kernel::keys::{EVERY_SCOPE, MINE as MINING, PLAY, TIP, TRADE};
use mine_kernel::state::Instructions;
use mine_kernel::{
    AccountId, Amount, Asset, Authority, Effect, Item, KeyGrant, Lobby, Params, Refusal, Tx,
    TxBody, MINE,
};

/// A session key's day in these tests, in blocks.
const DAY_BLOCKS: u64 = 10;

/// A key that is nobody's account: `k(1)` to `k(9)`.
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

fn revoke(key: AccountId) -> TxBody {
    TxBody::RevokeKey {
        by: Authority::AccountKey,
        key,
    }
}

/// Every scope, 100 MINE a day, 5 MINE of tips, good for 500 blocks.
fn full(c: &Chain, key: AccountId) -> TxBody {
    grant(key, EVERY_SCOPE, 100 * MINE, 5 * MINE, c.s.height + 500)
}

fn tip(to: AccountId, amount: Amount) -> TxBody {
    TxBody::Transfer {
        to,
        asset: Asset::Mine,
        amount,
        tag: 7,
    }
}

trait Keys {
    fn key(&self, account: AccountId, key: AccountId) -> mine_kernel::SessionKey;
    fn by(&self, account: AccountId, key: AccountId, body: TxBody) -> Item;
    fn run_by(&mut self, account: AccountId, key: AccountId, body: TxBody) -> Vec<Effect>;
    fn refuse_by(&mut self, account: AccountId, key: AccountId, body: TxBody, why: Refusal);
    fn held(&self, account: AccountId) -> Amount;
    fn to_day_start(&mut self);
}

impl Keys for Chain {
    fn key(&self, account: AccountId, key: AccountId) -> mine_kernel::SessionKey {
        *self
            .s
            .keys
            .get(&account)
            .and_then(|ring| ring.get(&key))
            .expect("the account has the key")
    }

    /// A transaction for `account` signed by `key`, with the key's nonce as the state has it.
    fn by(&self, account: AccountId, key: AccountId, body: TxBody) -> Item {
        let nonce = self
            .s
            .keys
            .get(&account)
            .and_then(|ring| ring.get(&key))
            .map_or(0, |live| live.nonce);
        Item::Session {
            key,
            tx: Tx {
                signer: account,
                nonce,
                body,
            },
        }
    }

    fn run_by(&mut self, account: AccountId, key: AccountId, body: TxBody) -> Vec<Effect> {
        let item = self.by(account, key, body);
        self.ok(vec![item])
    }

    /// A session key's transaction refused past its nonce. Asserts the exact refusal, and that
    /// nothing changed but the height and the key's own record: its nonce, its count in its
    /// lane, and its day. The account's nonce, allowance and every balance are as they were.
    fn refuse_by(&mut self, account: AccountId, key: AccountId, body: TxBody, why: Refusal) {
        let play = matches!(body, TxBody::Enter { .. } | TxBody::Leave { .. });
        let before = self.s.clone();
        let item = self.by(account, key, body);
        let effects = self.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
        let mut expected = before;
        expected.height += 1;
        let (epoch, day) = (expected.epoch, expected.key_day());
        if !play {
            // The allowance is the account's: one count for its owners and its keys together.
            let lane = &mut expected
                .accounts
                .get_mut(&account)
                .expect("an account")
                .lane;
            if lane.general_epoch != epoch {
                lane.general_epoch = epoch;
                lane.general = 0;
            }
            lane.general += 1;
        }
        let ring = expected.keys.get_mut(&account).expect("a ring");
        let live = ring
            .keys
            .iter_mut()
            .find(|live| live.key == key)
            .expect("the key");
        live.nonce += 1;
        if !play {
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
        assert_eq!(
            self.s, expected,
            "a refused session transaction changed more than the key's own record and the account's count"
        );
    }

    /// All the MINE in an account's own record.
    fn held(&self, account: AccountId) -> Amount {
        let a = &self.s.accounts[&account];
        a.mine + a.bound
    }

    /// Empty blocks until the next block is the first of a key's day.
    fn to_day_start(&mut self) {
        while !(self.s.height + 1).is_multiple_of(DAY_BLOCKS) {
            self.block(vec![]);
        }
    }
}

// ---- Who adds and removes a key ----

#[test]
fn the_accounts_own_key_authorises_a_session_key_on_terms() {
    let mut c = chain();
    let expires = c.s.height + 500;
    c.run(u(1), grant(k(1), PLAY | MINING, 30 * MINE, MINE, expires));
    let live = c.key(u(1), k(1));
    assert_eq!(
        (live.scope, live.limit, live.tips, live.expires, live.nonce),
        (PLAY | MINING, 30 * MINE, MINE, expires, 0)
    );
    assert_eq!((live.spent, live.tipped), (0, 0));
    // The key signs a buy-in for the account: the account's own MINE is held, and the
    // account's nonce does not move.
    let nonce = c.nonce_of(u(1));
    let before = c.held(u(1));
    c.run_by(u(1), k(1), enter(LOWEST));
    assert_eq!(c.held(u(1)), before - MINE);
    assert_eq!(c.nonce_of(u(1)), nonce);
    assert_eq!(c.key(u(1), k(1)).nonce, 1);
    assert_eq!(c.key(u(1), k(1)).spent, MINE);
    assert!(c.s.holds.contains_key(&(LOWEST, u(1))));
}

#[test]
fn a_session_key_can_neither_authorise_nor_revoke_a_key() {
    let mut c = chain();
    let body = full(&c, k(1));
    c.run(u(1), body);
    let body = full(&c, k(2));
    c.run(u(1), body);
    // Itself on wider terms, another key, a key of the thief's own, and either revocation.
    let wider = grant(
        k(1),
        EVERY_SCOPE,
        1_000_000 * MINE,
        1_000 * MINE,
        c.s.height + 900,
    );
    c.refuse_by(u(1), k(1), wider, Refusal::NotOwner);
    let another = full(&c, k(3));
    c.refuse_by(u(1), k(1), another, Refusal::NotOwner);
    c.refuse_by(u(1), k(1), revoke(k(2)), Refusal::NotOwner);
    c.refuse_by(u(1), k(1), revoke(k(1)), Refusal::NotOwner);
    assert_eq!(c.s.keys[&u(1)].keys.len(), 2);
    assert_eq!(c.key(u(1), k(1)).limit, 100 * MINE);
}

#[test]
fn a_key_the_account_never_authorised_or_has_revoked_signs_nothing() {
    let mut c = chain();
    // No ring at all, then a ring without the key: nothing changes but the height.
    let stranger = c.by(u(1), k(1), enter(LOWEST));
    c.refuse_item(stranger, Refusal::NoSuchKey);
    let body = full(&c, k(1));
    c.run(u(1), body);
    let stranger = c.by(u(1), k(2), enter(LOWEST));
    c.refuse_item(stranger, Refusal::NoSuchKey);
    // A key of another account's ring is not this account's.
    let body = full(&c, k(2));
    c.run(u(2), body);
    let borrowed = c.by(u(1), k(2), enter(LOWEST));
    c.refuse_item(borrowed, Refusal::NoSuchKey);
    // Revoked: the same key, with the nonce it would have used, signs nothing.
    c.run_by(u(1), k(1), enter(LOWEST));
    let next = c.by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.run(u(1), revoke(k(1)));
    c.refuse_item(next, Refusal::NoSuchKey);
    // And a key that is not there cannot be revoked.
    c.refuse_tx(u(1), revoke(k(1)), Refusal::NoSuchKey);
    c.refuse_tx(u(3), revoke(k(1)), Refusal::NoSuchKey);
}

#[test]
fn a_revocation_holds_from_its_place_in_the_block() {
    let mut c = chain();
    let body = full(&c, k(1));
    c.run(u(1), body);
    // The key's buy-in before the revocation is carried out; its leaving after it is not.
    let first = c.by(u(1), k(1), enter(LOWEST));
    let Item::Session { key, mut tx } = c.by(u(1), k(1), TxBody::Leave { lobby: LOWEST }) else {
        unreachable!()
    };
    tx.nonce += 1;
    let effects = c.block(vec![
        first,
        c.tx(u(1), revoke(k(1))),
        Item::Session { key, tx },
    ]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 2,
            why: Refusal::NoSuchKey
        }]
    );
    assert!(c.s.holds.contains_key(&(LOWEST, u(1))));
    assert!(c.s.keys[&u(1)].keys.is_empty());
}

#[test]
fn a_revoked_key_added_back_begins_past_every_nonce_it_used() {
    let mut c = chain();
    let body = full(&c, k(1));
    c.run(u(1), body);
    // Four transactions of the key, kept as an eavesdropper would keep them.
    let mut seen = Vec::new();
    for _ in 0..2 {
        for body in [enter(LOWEST), TxBody::Leave { lobby: LOWEST }] {
            let item = c.by(u(1), k(1), body);
            seen.push(item.clone());
            c.ok(vec![item]);
        }
    }
    assert_eq!(c.key(u(1), k(1)).nonce, 4);
    c.run(u(1), revoke(k(1)));
    assert_eq!(c.s.keys[&u(1)].floor, 4);
    let body = full(&c, k(1));
    c.run(u(1), body);
    assert_eq!(c.key(u(1), k(1)).nonce, 4);
    // Not one of the old transactions is accepted again.
    for item in seen {
        c.refuse_item(item, Refusal::BadNonce);
    }
    // A key that expires and is pushed out by a new grant raises the floor the same way.
    let body = grant(k(2), PLAY, 20 * MINE, 0, c.s.height + 3);
    c.run(u(1), body);
    assert_eq!(c.key(u(1), k(2)).nonce, 4);
    c.run_by(u(1), k(2), enter(LOWEST));
    c.run_by(u(1), k(2), enter(batched(1)));
    c.block(vec![]);
    assert_eq!(c.s.keys[&u(1)].floor, 4);
    let body = full(&c, k(3));
    c.run(u(1), body);
    assert!(c.s.keys[&u(1)].get(&k(2)).is_none());
    assert_eq!(c.s.keys[&u(1)].floor, 6);
    assert_eq!(c.key(u(1), k(3)).nonce, 6);
}

#[test]
fn a_nonce_that_is_not_the_keys_next_is_refused_and_the_accounts_is_never_used() {
    let mut c = chain();
    let body = full(&c, k(1));
    c.run(u(1), body);
    // The account's nonce is two by now; the key's is nought, and only the key's counts.
    assert_eq!(c.nonce_of(u(1)), 1);
    c.run(u(1), transfer(u(2), MINE));
    let with = |nonce: u64| Item::Session {
        key: k(1),
        tx: Tx {
            signer: u(1),
            nonce,
            body: enter(LOWEST),
        },
    };
    c.refuse_item(with(2), Refusal::BadNonce);
    c.refuse_item(with(1), Refusal::BadNonce);
    c.ok(vec![with(0)]);
    c.refuse_item(with(0), Refusal::BadNonce);
    assert_eq!(c.nonce_of(u(1)), 2);
}

#[test]
fn a_session_key_cannot_use_up_the_accounts_allowance_or_delay_a_revocation() {
    let mut c = chain();
    let body = full(&c, k(1));
    c.run(u(1), body);
    let nonce = c.nonce_of(u(1));
    // The allowance is the account's, one count for its own key and its session keys together.
    // The key sends refused transactions until the account's allowance for the epoch is gone.
    let mut sent = 0;
    while c.s.accounts[&u(1)].lane.general < c.s.allowance_of(&u(1)) {
        c.refuse_by(u(1), k(1), tip(u(2), 6 * MINE), Refusal::OverTips);
        sent += 1;
    }
    assert!(sent > 50);
    let spent = c.by(u(1), k(1), tip(u(2), MINE));
    c.refuse_item(spent, Refusal::AllowanceSpent);
    // The account's own key is refused the same for anything else: the count is one.
    let own = c.tx(u(1), tip(u(2), MINE));
    c.refuse_item(own, Refusal::AllowanceSpent);
    // But the key's nonce is its own, so the account's is where it was, and the account's
    // revocation of the key is paid for from its spare allowance: it lands in the same epoch.
    assert_eq!(c.nonce_of(u(1)), nonce);
    c.run(u(1), revoke(k(1)));
    assert!(c.s.keys[&u(1)].keys.is_empty());
    assert_eq!(c.s.keys[&u(1)].spare, 1);
}

#[test]
fn an_accounts_session_keys_together_send_no_more_than_the_accounts_allowance() {
    let mut c = chain();
    for n in 1..=4 {
        let body = full(&c, k(n));
        c.run(u(1), body);
    }
    // A new hour, so that the four authorisations are not in the count.
    c.after(HOUR, vec![]);
    let allowance = c.s.allowance_of(&u(1));
    // The four keys take turns, each sending what is refused by its own rule, until none may.
    let mut sent = [0u32; 4];
    let mut turn = 0;
    loop {
        let key = k(turn as u8 % 4 + 1);
        let item = c.by(u(1), key, tip(u(2), 6 * MINE));
        let effects = c.block(vec![item]);
        match effects.as_slice() {
            [Effect::Refused {
                why: Refusal::OverTips,
                ..
            }] => sent[turn % 4] += 1,
            [Effect::Refused {
                why: Refusal::AllowanceSpent,
                ..
            }] => break,
            other => panic!("{other:?}"),
        }
        turn += 1;
    }
    // Together they sent exactly the account's allowance: not four of them.
    assert_eq!(sent.iter().sum::<u32>(), allowance);
    assert!(sent.iter().all(|n| *n >= allowance / 4));
    for n in 1..=4 {
        let item = c.by(u(1), k(n), tip(u(2), MINE));
        c.refuse_item(item, Refusal::AllowanceSpent);
    }
}

#[test]
fn one_key_under_two_accounts_signs_for_each_on_its_own_terms() {
    let mut c = chain();
    let a = grant(k(1), PLAY, 2 * MINE, 0, c.s.height + 500);
    let b = grant(k(1), TIP, 0, 3 * MINE, c.s.height + 500);
    c.run(u(1), a);
    c.run(u(2), b);
    // For the first account it plays and cannot tip; for the second it tips and cannot play.
    c.run_by(u(1), k(1), enter(LOWEST));
    c.refuse_by(u(1), k(1), tip(u(3), MINE), Refusal::OutOfScope);
    c.run_by(u(2), k(1), tip(u(3), MINE));
    c.refuse_by(u(2), k(1), enter(LOWEST), Refusal::OutOfScope);
    // Each ring counts its own nonce and its own day.
    assert_eq!((c.key(u(1), k(1)).nonce, c.key(u(2), k(1)).nonce), (2, 2));
    assert_eq!(
        (c.key(u(1), k(1)).spent, c.key(u(2), k(1)).spent),
        (MINE, 0)
    );
    assert_eq!(
        (c.key(u(1), k(1)).tipped, c.key(u(2), k(1)).tipped),
        (0, MINE)
    );
    // Revoking it under one leaves it under the other.
    c.run(u(1), revoke(k(1)));
    c.run_by(u(2), k(1), tip(u(3), MINE));
    // A key that is itself an account may be another account's session key, and is still
    // its own account's key.
    let body = full(&c, u(4));
    c.run(u(1), body);
    c.run_by(u(1), u(4), enter(batched(1)));
    c.run(u(4), transfer(u(5), MINE));
}

#[test]
fn a_grant_that_names_the_account_no_scope_or_a_bad_expiry_is_refused() {
    let mut c = chain();
    let h = c.s.height;
    let life = c.s.params.key_life_blocks;
    c.refuse_tx(u(1), grant(u(1), PLAY, MINE, 0, h + 50), Refusal::BadKey);
    c.refuse_tx(u(1), grant(k(1), 0, MINE, 0, h + 50), Refusal::BadKey);
    c.refuse_tx(u(1), grant(k(1), 16, MINE, 0, h + 50), Refusal::BadKey);
    c.refuse_tx(
        u(1),
        grant(k(1), PLAY | 128, MINE, 0, h + 50),
        Refusal::BadKey,
    );
    // The block these are applied in is the state's height plus one. A non-zero expiry must be
    // after it (expires == 0 is the permanent-until-revoked sentinel).
    let at = c.s.height + 1;
    assert!(at > 1);
    c.refuse_tx(u(1), grant(k(1), PLAY, MINE, 0, at), Refusal::BadKey);
    c.refuse_tx(u(1), grant(k(1), PLAY, MINE, 0, at - 1), Refusal::BadKey);
    let at = c.s.height + 1;
    c.refuse_tx(
        u(1),
        grant(k(1), PLAY, MINE, 0, at + life + 1),
        Refusal::BadKey,
    );
    let at = c.s.height + 1;
    c.run(u(1), grant(k(1), PLAY, MINE, 0, at + life));
    let at = c.s.height + 1;
    c.run(u(1), grant(k(2), PLAY, MINE, 0, at + 1));
    assert!(c.s.keys[&u(1)].keys.len() == 2);
}

#[test]
fn a_project_key_has_no_session_keys() {
    let mut c = chain();
    for key in [treasury(), faucet_operator(), bot(0), fleet(0)] {
        let body = full(&c, k(1));
        c.refuse_tx(key, body, Refusal::NotAllowed);
    }
    assert!(c.s.keys.is_empty());
}

#[test]
fn an_account_has_at_most_four_session_keys_and_an_expired_one_makes_room() {
    let mut c = chain();
    assert_eq!(c.s.params.keys_most, 4);
    for n in 1..=3 {
        let body = full(&c, k(n));
        c.run(u(1), body);
    }
    let short = grant(k(4), PLAY, MINE, 0, c.s.height + 3);
    c.run(u(1), short);
    // Full: a fifth is refused, and the four are as they were.
    let fifth = full(&c, k(5));
    c.refuse_tx(u(1), fifth, Refusal::KeysFull);
    assert_eq!(c.s.keys[&u(1)].keys.len(), 4);
    // New terms for a key the ring has are not a fifth.
    let again = grant(k(2), TIP, 0, MINE, c.s.height + 9);
    c.run(u(1), again);
    assert_eq!(c.key(u(1), k(2)).scope, TIP);
    // Once the short key's last height has passed, a new key takes its place.
    assert!(c.s.height + 1 > c.key(u(1), k(4)).expires);
    let fifth = full(&c, k(5));
    c.run(u(1), fifth);
    let ring = &c.s.keys[&u(1)];
    assert_eq!(ring.keys.len(), 4);
    assert!(ring.get(&k(4)).is_none() && ring.get(&k(5)).is_some());
    // And the account's own key can always make room by revoking.
    let sixth = full(&c, k(6));
    c.refuse_tx(u(1), sixth, Refusal::KeysFull);
    c.run(u(1), revoke(k(1)));
    let sixth = full(&c, k(6));
    c.run(u(1), sixth);
    // No other account's ring was touched, and nobody else can fill this one.
    assert_eq!(c.s.keys.len(), 1);
}

#[test]
fn new_terms_for_a_key_keep_its_nonce_and_what_it_spent_today() {
    let mut c = chain();
    c.to_day_start();
    let body = grant(k(1), PLAY, 3 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    c.run_by(u(1), k(1), enter(LOWEST));
    c.refuse_by(u(1), k(1), enter(batched(1)), Refusal::OverLimit);
    // A higher limit from the account's key: the key goes on from where it was.
    let body = grant(k(1), PLAY, 20 * MINE, 0, c.s.height + 400);
    c.run(u(1), body);
    let live = c.key(u(1), k(1));
    assert_eq!((live.nonce, live.spent, live.limit), (2, MINE, 20 * MINE));
    c.run_by(u(1), k(1), enter(batched(1)));
    assert_eq!(c.key(u(1), k(1)).spent, 11 * MINE);
    // A lower one, under what it has already spent today: it spends nothing more today.
    let body = grant(k(1), PLAY | TIP, 5 * MINE, MINE, c.s.height + 400);
    c.run(u(1), body);
    assert_eq!(c.key(u(1), k(1)).spent, 11 * MINE);
    c.refuse_by(u(1), k(1), enter(batched(2)), Refusal::OverLimit);
    c.run_by(u(1), k(1), tip(u(2), MINE));
    // Asking again for the same terms does not begin the day again.
    let body = grant(k(1), PLAY | TIP, 5 * MINE, MINE, c.s.height + 400);
    c.run(u(1), body);
    c.refuse_by(u(1), k(1), tip(u(2), 1), Refusal::OverTips);
}

// ---- Expiry ----

#[test]
fn a_session_key_signs_up_to_its_last_height_and_not_after() {
    let mut c = chain();
    let expires = c.s.height + 4;
    c.run(u(1), grant(k(1), EVERY_SCOPE, 100 * MINE, MINE, expires));
    while c.s.height + 1 < expires {
        c.block(vec![]);
    }
    // The block at its last height carries its transaction out.
    c.run_by(u(1), k(1), enter(LOWEST));
    assert_eq!(c.s.height, expires);
    // The next block does not, and nothing at all changes: not even the key's nonce.
    let late = c.by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.refuse_item(late, Refusal::KeyExpired);
    let late = c.by(u(1), k(1), tip(u(2), MINE));
    c.refuse_item(late, Refusal::KeyExpired);
    // The node is told the same for what is not a kernel transaction, by the block's height.
    assert_eq!(c.s.key_may(&u(1), &k(1), PLAY, expires), Ok(()));
    assert_eq!(
        c.s.key_may(&u(1), &k(1), PLAY, expires + 1),
        Err(Refusal::KeyExpired)
    );
    c.block(vec![]);
    // An expired key can still be revoked, and a revocation and an expiry in one block agree:
    // whichever comes first, the key signs nothing.
    let late = c.by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    let effects = c.block(vec![late.clone(), c.tx(u(1), revoke(k(1))), late]);
    assert_eq!(
        effects,
        vec![
            Effect::Refused {
                item: 0,
                why: Refusal::KeyExpired
            },
            Effect::Refused {
                item: 2,
                why: Refusal::NoSuchKey
            }
        ]
    );
    // New terms from the account's key bring an expired key back, at the nonce it had.
    let expires = c.s.height + 2;
    c.run(u(1), grant(k(2), PLAY, MINE, 0, expires));
    c.block(vec![]);
    c.block(vec![]);
    let late = c.by(u(1), k(2), enter(batched(1)));
    c.refuse_item(late, Refusal::KeyExpired);
    let body = full(&c, k(2));
    c.run(u(1), body);
    c.run_by(u(1), k(2), enter(batched(1)));
}

#[test]
fn a_permanent_session_key_signs_forever_until_explicitly_revoked() {
    let mut c = chain();
    // Plain key authorises a permanent session key (`expires == 0`).
    c.run(u(1), grant(k(1), EVERY_SCOPE, 100 * MINE, 5 * MINE, 0));
    let live = c.key(u(1), k(1));
    assert_eq!(live.expires, 0);
    assert!(!mine_kernel::keys::is_expired(c.s.height, 0));

    // Jump ten billion blocks into the future: key_may and real transactions still succeed.
    let far_future = c.s.height + 10_000_000_000;
    assert!(!mine_kernel::keys::is_expired(far_future, 0));
    assert_eq!(c.s.key_may(&u(1), &k(1), PLAY, far_future), Ok(()));
    assert_eq!(c.s.key_may(&u(1), &k(1), MINING, far_future), Ok(()));
    c.s.height = far_future;
    c.run_by(u(1), k(1), enter(LOWEST));
    c.run_by(u(1), k(1), tip(u(2), MINE));
    assert_eq!(c.key(u(1), k(1)).nonce, 2);

    // Permanent keys stay live and are never treated as expired when checking room or granting new keys.
    for n in 2..=4 {
        c.run(u(1), grant(k(n), PLAY, 10 * MINE, 0, 0));
    }
    let most = c.s.params.keys_most as usize;
    assert!(!c.s.keys[&u(1)].has_room(&k(5), c.s.height + 10_000_000_000, most));
    c.refuse_tx(u(1), grant(k(5), PLAY, 10 * MINE, 0, 0), Refusal::KeysFull);
    assert_eq!(c.s.keys[&u(1)].keys.len(), most);

    // Explicit RevokeKey immediately revokes it (`NoSuchKey`).
    let pending_tx = c.by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.run(u(1), revoke(k(1)));
    assert_eq!(
        c.s.key_may(&u(1), &k(1), PLAY, c.s.height + 1),
        Err(Refusal::NoSuchKey)
    );
    c.refuse_item(pending_tx, Refusal::NoSuchKey);
}

// ---- Scope ----

#[test]
fn a_session_key_does_only_what_its_scope_names() {
    let mut c = chain();
    let until = c.s.height + 500;
    c.run(u(1), grant(k(1), PLAY, 100 * MINE, 5 * MINE, until));
    c.run(u(1), grant(k(2), MINING, 100 * MINE, 5 * MINE, until));
    c.run(u(1), grant(k(3), TRADE, 100 * MINE, 5 * MINE, until));
    c.run(u(1), grant(k(4), TIP, 100 * MINE, 5 * MINE, until));
    let acts: [(u8, TxBody); 6] = [
        (PLAY, enter(LOWEST)),
        (PLAY, TxBody::Leave { lobby: LOWEST }),
        (TRADE, swap(Asset::Mine, MINE, 0)),
        (
            TRADE,
            TxBody::SetWaiting {
                sell: Asset::Mine,
                amount: MINE,
                // A price the pool will not reach, so that the swap is still waiting.
                min_out: 1_000 * MINE,
                then_stake: false,
            },
        ),
        (TRADE, TxBody::CancelWaiting),
        (TIP, tip(u(2), MINE)),
    ];
    for (needs, body) in acts {
        for (n, scope) in [(1, PLAY), (2, MINING), (3, TRADE), (4, TIP)] {
            if scope == needs {
                c.run_by(u(1), k(n), body.clone());
            } else {
                c.refuse_by(u(1), k(n), body.clone(), Refusal::OutOfScope);
            }
        }
    }
    // What is not a kernel transaction is asked of the kernel by the node.
    for (n, scope) in [(1, PLAY), (2, MINING), (3, TRADE), (4, TIP)] {
        for asked in [PLAY, MINING] {
            let expected = if asked == scope {
                Ok(())
            } else {
                Err(Refusal::OutOfScope)
            };
            assert_eq!(c.s.key_may(&u(1), &k(n), asked, c.s.height + 1), expected);
        }
    }
    assert_eq!(c.s.key_may(&u(1), &k(5), PLAY, 0), Err(Refusal::NoSuchKey));
    assert_eq!(c.s.key_may(&u(2), &k(1), PLAY, 0), Err(Refusal::NoSuchKey));
}

#[test]
fn no_session_key_may_stake_invite_instruct_delegate_send_embers_or_enter_a_room() {
    let mut c = chain();
    c.open_staking();
    let body = full(&c, k(1));
    c.run(u(1), body);
    // Embers to send, a stake to unstake and a delegation to end, all made by the account's key.
    c.run(u(1), swap(Asset::Mine, 50 * MINE, 0));
    c.run(
        u(1),
        TxBody::Stake {
            amount: 10 * MINE,
            months: 0,
        },
    );
    c.run(
        u(1),
        TxBody::Delegate {
            key: k(7),
            budget: MINE,
            expires_epoch: c.s.epoch + 5,
            agent_bps: 0,
        },
    );
    assert!(c.embers_of(u(1)) > 0);
    let before = (c.held(u(1)), c.embers_of(u(1)), c.staked_of(u(1)));
    let refused: Vec<TxBody> = vec![
        send_embers(u(2), 1),
        TxBody::Invite {
            to: u(40),
            amount: MINE,
        },
        TxBody::FaucetGrant {
            to: u(2),
            daily: false,
        },
        TxBody::Delegate {
            key: k(8),
            budget: MINE,
            expires_epoch: c.s.epoch + 5,
            agent_bps: 0,
        },
        TxBody::Revoke { key: k(7) },
        TxBody::Stake {
            amount: MINE,
            months: 0,
        },
        TxBody::Unstake { amount: MINE },
        TxBody::ChooseTerm { months: 48 },
        TxBody::ExtendLock { months: 48 },
        TxBody::Instruct(Instructions {
            win_send_bps: 10_000,
            win_send_to: Some(u(2)),
            ..Instructions::default()
        }),
        TxBody::SetWaiting {
            sell: Asset::Ember,
            amount: 1,
            min_out: 1,
            then_stake: true,
        },
        // A private room is seated by its host: the account's own key buys in there.
        enter(room(0, 9)),
        enter(Lobby { tier: 1, room: 1 }),
    ];
    for body in refused {
        c.refuse_by(u(1), k(1), body, Refusal::OutOfScope);
    }
    assert_eq!((c.held(u(1)), c.embers_of(u(1)), c.staked_of(u(1))), before);
    assert_eq!(c.s.accounts[&u(1)].instructions, Instructions::default());
}

// ---- The daily limit ----

#[test]
fn a_session_key_spends_up_to_its_daily_limit_and_not_a_unit_more() {
    let mut c = chain();
    c.to_day_start();
    // 12 MINE a day: a buy-in of 10, one of 1, and a sale of exactly what is left.
    let body = grant(k(1), PLAY | TRADE, 12 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    let before = c.held(u(1));
    c.run_by(u(1), k(1), enter(batched(1)));
    c.run_by(u(1), k(1), enter(LOWEST));
    assert_eq!(c.key(u(1), k(1)).spent, 11 * MINE);
    c.refuse_by(
        u(1),
        k(1),
        swap(Asset::Mine, MINE + 1, 0),
        Refusal::OverLimit,
    );
    c.refuse_by(u(1), k(1), enter(batched(2)), Refusal::OverLimit);
    c.run_by(u(1), k(1), swap(Asset::Mine, MINE, 0));
    assert_eq!(c.key(u(1), k(1)).spent, 12 * MINE);
    // At the limit, one unit is refused, in every form that spends.
    c.refuse_by(u(1), k(1), swap(Asset::Mine, 1, 0), Refusal::OverLimit);
    c.refuse_by(
        u(1),
        k(1),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: 1,
            min_out: 1,
            then_stake: false,
        },
        Refusal::OverLimit,
    );
    assert_eq!(c.held(u(1)), before - 12 * MINE);
    // What costs nothing still goes through, and gives nothing back to spend again.
    c.run_by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    assert_eq!(c.held(u(1)), before - 11 * MINE);
    c.refuse_by(u(1), k(1), enter(LOWEST), Refusal::OverLimit);
    // A limit of nothing spends nothing; an amount that would overflow the count is refused.
    let body = grant(k(2), EVERY_SCOPE, 0, 0, c.s.height + 500);
    c.run(u(1), body);
    c.refuse_by(u(1), k(2), enter(LOWEST), Refusal::OverLimit);
    c.refuse_by(
        u(1),
        k(2),
        swap(Asset::Mine, Amount::MAX, 0),
        Refusal::OverLimit,
    );
    c.refuse_by(
        u(1),
        k(1),
        swap(Asset::Mine, Amount::MAX, 0),
        Refusal::OverLimit,
    );
    // The account's own key is bound by none of it.
    c.run(u(1), enter(batched(2)));
}

#[test]
fn the_limit_counts_within_a_day_of_blocks_and_begins_again_at_the_next() {
    let mut c = chain();
    c.to_day_start();
    // The grant's block is the first of a day.
    let body = grant(k(1), PLAY | TIP, 2 * MINE, MINE, c.s.height + 500);
    c.run(u(1), body);
    assert_eq!(c.s.height % DAY_BLOCKS, 0);
    let day = c.s.key_day();
    let before = c.held(u(1));
    c.run_by(u(1), k(1), enter(LOWEST));
    c.run_by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.run_by(u(1), k(1), enter(LOWEST));
    c.run_by(u(1), k(1), tip(u(2), MINE));
    // In the day's last block the count still stands.
    while !(c.s.height + 2).is_multiple_of(DAY_BLOCKS) {
        c.block(vec![]);
    }
    c.refuse_by(u(1), k(1), tip(u(2), 1), Refusal::OverTips);
    assert_eq!(c.s.height % DAY_BLOCKS, DAY_BLOCKS - 1);
    assert_eq!(c.s.key_day(), day);
    assert_eq!(c.key(u(1), k(1)).spent, 2 * MINE);
    assert_eq!(c.held(u(1)), before - 2 * MINE);
    // The first block of the next day: the key has its limit and its tips again. Across the
    // boundary it took two days' worth within a few blocks, which is the most a day counted in
    // blocks allows: twice the limit and twice the tips in any span that crosses one boundary.
    c.run_by(u(1), k(1), tip(u(2), MINE));
    assert_eq!(c.s.key_day(), day + 1);
    assert_eq!(c.s.height % DAY_BLOCKS, 0);
    assert_eq!(
        (c.key(u(1), k(1)).spent, c.key(u(1), k(1)).tipped),
        (0, MINE)
    );
    c.run_by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.run_by(u(1), k(1), enter(LOWEST));
    c.run_by(u(1), k(1), TxBody::Leave { lobby: LOWEST });
    c.run_by(u(1), k(1), enter(LOWEST));
    assert_eq!(c.key(u(1), k(1)).spent, 2 * MINE);
    c.refuse_by(u(1), k(1), tip(u(2), 1), Refusal::OverTips);
    c.refuse_by(u(1), k(1), enter(batched(1)), Refusal::OverLimit);
    // One buy-in is held and two tips are gone; the buy-ins that came back took nothing.
    assert_eq!(c.held(u(1)), before - 3 * MINE);
}

#[test]
fn a_refused_transaction_counts_nothing_and_a_returned_one_still_counts() {
    let mut c = chain();
    c.to_day_start();
    let body = grant(k(1), PLAY | TRADE, 1_000 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    // The account holds 250 MINE: a sale of 300 is refused by its own rule and counts nothing.
    c.refuse_by(
        u(1),
        k(1),
        swap(Asset::Mine, 300 * MINE, 0),
        Refusal::Insufficient,
    );
    c.refuse_by(
        u(1),
        k(1),
        enter(Lobby { tier: 9, room: 0 }),
        Refusal::NoSuchTier,
    );
    assert_eq!(c.key(u(1), k(1)).spent, 0);
    // A sale whose least is not met comes back whole in the same block, and still counts: the
    // limit is on what the key put at risk, counted gross.
    let before = c.held(u(1));
    let effects = c.run_by(u(1), k(1), swap(Asset::Mine, 40 * MINE, Amount::MAX));
    assert!(matches!(
        batch_cleared(&effects),
        Effect::BatchCleared { unmet: 1, .. }
    ));
    assert_eq!(c.held(u(1)), before);
    assert_eq!(c.key(u(1), k(1)).spent, 40 * MINE);
    // So does a buy-in that is given back.
    c.run_by(u(1), k(1), enter(batched(1)));
    c.run_by(u(1), k(1), TxBody::Leave { lobby: batched(1) });
    assert_eq!(c.held(u(1)), before);
    assert_eq!(c.key(u(1), k(1)).spent, 50 * MINE);
}

#[test]
fn embers_sold_count_at_the_pools_price() {
    let mut c = chain();
    c.to_day_start();
    c.run(u(1), swap(Asset::Mine, 200 * MINE, 0));
    let embers = c.embers_of(u(1));
    assert!(embers > 0);
    // One Ember is about 1,000 MINE in the pool. A limit of 100 MINE sells under a tenth of one.
    let body = grant(k(1), TRADE, 100 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    let (pool_mine, pool_embers) = (c.s.pool.mine, c.s.pool.embers);
    let worth = |e: Amount| ratio(e, pool_mine, pool_embers) + 1;
    c.refuse_by(
        u(1),
        k(1),
        swap(Asset::Ember, embers, 0),
        Refusal::OverLimit,
    );
    let some = embers / 4;
    assert!(worth(some) < 100 * MINE);
    c.run_by(u(1), k(1), swap(Asset::Ember, some, 0));
    assert_eq!(c.key(u(1), k(1)).spent, worth(some));
    // The largest sale that still fits, and one unit of Embers past it.
    let (pool_mine, pool_embers) = (c.s.pool.mine, c.s.pool.embers);
    let left = 100 * MINE - c.key(u(1), k(1)).spent;
    let most = ratio(left - 1, pool_embers, pool_mine);
    let over = most + pool_embers / pool_mine + 2;
    c.refuse_by(u(1), k(1), swap(Asset::Ember, over, 0), Refusal::OverLimit);
    c.run_by(u(1), k(1), swap(Asset::Ember, most, 0));
    assert!(c.key(u(1), k(1)).spent <= 100 * MINE);
}

// ---- Tips ----

#[test]
fn a_session_key_tips_up_to_its_daily_allowance_and_not_a_unit_more() {
    let mut c = chain();
    c.to_day_start();
    let body = grant(k(1), PLAY | TIP, 100 * MINE, 3 * MINE, c.s.height + 500);
    c.run(u(1), body);
    let (a, b) = (c.held(u(1)), c.held(u(2)));
    c.run_by(u(1), k(1), tip(u(2), 2 * MINE));
    c.refuse_by(u(1), k(1), tip(u(2), MINE + 1), Refusal::OverTips);
    c.run_by(u(1), k(1), tip(u(3), MINE));
    c.refuse_by(u(1), k(1), tip(u(2), 1), Refusal::OverTips);
    assert_eq!((c.held(u(1)), c.held(u(2))), (a - 3 * MINE, b + 2 * MINE));
    // The allowance is apart from the limit: tips take nothing from it, and it is not a way
    // to send what the limit has left.
    assert_eq!(c.key(u(1), k(1)).spent, 0);
    assert_eq!(c.key(u(1), k(1)).tipped, 3 * MINE);
    c.run_by(u(1), k(1), enter(batched(1)));
    // A tip is a transfer and keeps a transfer's own rules.
    c.to_day_start();
    c.refuse_by(u(1), k(1), tip(u(1), MINE), Refusal::SelfTransfer);
    c.refuse_by(u(1), k(1), tip(u(2), 0), Refusal::ZeroAmount);
    c.refuse_by(
        u(1),
        k(1),
        tip(faucet_operator(), MINE),
        Refusal::NotAllowed,
    );
    assert_eq!(c.key(u(1), k(1)).tipped, 0);
    // An allowance of nothing sends nothing.
    let body = grant(k(2), TIP, 100 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    c.refuse_by(u(1), k(2), tip(u(2), 1), Refusal::OverTips);
}

#[test]
fn winnings_paid_into_the_account_leave_by_tips_no_faster() {
    let mut c = chain();
    c.to_day_start();
    for n in 1..=2 {
        let body = grant(k(n), PLAY | TIP, 100 * MINE, 2 * MINE, c.s.height + 500);
        c.run(u(n), body);
    }
    // Two seats at 100 MINE, both bought in by their session keys; the first takes the pool.
    let enters = vec![
        c.by(u(1), k(1), enter(batched(2))),
        c.by(u(2), k(2), enter(batched(2))),
    ];
    let mut items = enters;
    items.push(open(1, 1, batched(2), &[u(1), u(2)]));
    c.ok(items);
    let before = c.held(u(1));
    c.settle(1, vec![196 * MINE, 0]);
    assert_eq!(c.held(u(1)), before + 196 * MINE);
    // The winner's key can send on its tip allowance and nothing else of what arrived.
    c.run_by(u(1), k(1), tip(u(3), 2 * MINE));
    c.refuse_by(u(1), k(1), tip(u(3), 1), Refusal::OverTips);
    c.refuse_by(u(1), k(1), tip(u(3), 194 * MINE), Refusal::OverTips);
    assert_eq!(c.held(u(1)), before + 194 * MINE);
    // The loser's key lost what it bought in for: its limit, and not a unit past it.
    assert_eq!(c.key(u(2), k(2)).spent, 100 * MINE);
    c.refuse_by(u(2), k(2), enter(LOWEST), Refusal::OverLimit);
}

#[test]
fn a_session_key_counts_a_books_jackpot_feed_against_its_daily_limit() {
    // CASINO-GRILL, the jackpot feed and session keys: a book at a game with a pool takes its
    // feed on top of its stake, and a key's day counts both, so no key spends past its own limit
    // through the feed. The feed is still held to the pool's exact fraction (`check_feed`).
    let mut c = chain();
    let roulette = mine_kernel::GameId(100);
    c.ok(vec![Item::Table(mine_kernel::TableInput::HousePool {
        game: roulette,
        terms: mine_kernel::PoolTerms {
            feed_bps: 100,
            reserve_bps: 2_000,
            ceiling: 50 * MINE,
            start: 5 * MINE,
            end: mine_kernel::PoolEnd::Draw,
        },
    })]);
    // A book of `stake` at an even-money bet, paying the pool 1% of it on top.
    let book = |round: u64, stake: Amount, feed: Amount| TxBody::HouseBet {
        hand: None,
        round,
        game: roulette,
        stake,
        most_stake: stake,
        max_profit: stake,
        cost: stake / 19,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed,
    };
    let refused = |c: &mut Chain, item: Item, why: Refusal| {
        let effects = c.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
    };
    c.to_day_start();
    // 101 MINE a day: two books of 50 MINE and their feeds of half a MINE each, exactly.
    let body = grant(k(1), PLAY, 101 * MINE, 0, c.s.height + 500);
    c.run(u(1), body);
    let before = c.held(u(1));
    c.run_by(u(1), k(1), book(0, 50 * MINE, MINE / 2));
    assert_eq!(c.key(u(1), k(1)).spent, 50 * MINE + MINE / 2);
    c.run_by(u(1), k(1), book(1, 50 * MINE, MINE / 2));
    assert_eq!(c.key(u(1), k(1)).spent, 101 * MINE);
    assert_eq!(c.held(u(1)), before - 101 * MINE);
    // At the limit, the least book there is, feed and all, is refused.
    let item = c.by(u(1), k(1), book(2, MINE / 10, MINE / 1_000));
    refused(&mut c, item, Refusal::OverLimit);
    // A key whose limit is a book's stake alone may not stake it and feed the pool too.
    let body = grant(k(2), PLAY, 50 * MINE, 0, c.s.height + 500);
    c.run(u(2), body);
    let item = c.by(u(2), k(2), book(2, 50 * MINE, MINE / 2));
    refused(&mut c, item, Refusal::OverLimit);
    // Inside its limit, a feed that is not the pool's exact fraction is still refused.
    let item = c.by(u(2), k(2), book(2, 10 * MINE, 0));
    refused(&mut c, item, Refusal::HousePool);
    c.run_by(u(2), k(2), book(2, 10 * MINE, MINE / 10));
    assert_eq!(c.key(u(2), k(2)).spent, 10 * MINE + MINE / 10);
}
