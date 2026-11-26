//! Owners (GDD 11, "Keys"; `docs/build/WALLET.md`), one rule a test: who owns an account, how
//! its owners change, what a passkey may sign, every refusal and every boundary.

mod common;

use common::*;
use mine_kernel::keys::{EVERY_SCOPE, PLAY};
use mine_kernel::state::Instructions;
use mine_kernel::{
    AccountId, Amount, Asset, Authority, Effect, Item, KeyGrant, Lobby, Owner, OwnerChange, Params,
    Pending, Refusal, Tx, TxBody, MINE,
};

/// The wait of a change of owners in these tests, in blocks.
const WAIT: u64 = 20;
/// The longest a passkey may grant a session key for at once, in blocks.
const PROMPT_LIFE: u64 = 50;

/// A session key that is nobody's account.
fn k(n: u8) -> AccountId {
    mine_kernel::testkit::id(60 + n)
}

/// A plain key that is nobody's account: a secret phrase's key, an exported key.
fn plain(n: u8) -> (Owner, AccountId) {
    let id = mine_kernel::testkit::id(70 + n);
    (Owner::Key(id.0), id)
}

/// A passkey with the account it names by itself. The kernel takes the node's word for that
/// account and takes no hash.
fn passkey(n: u8) -> (Owner, AccountId) {
    let mut key = [n.wrapping_add(80); 33];
    key[0] = 2;
    (
        Owner::Passkey(key),
        mine_kernel::testkit::id(n.wrapping_add(180)),
    )
}

fn params() -> Params {
    let mut p = settled();
    p.key_day_blocks = 10;
    p.key_life_blocks = 1_000;
    p.owner_wait_blocks = WAIT;
    p.prompt_life_blocks = PROMPT_LIFE;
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

fn grant(key: AccountId, limit: Amount, tips: Amount, expires: u64) -> KeyGrant {
    KeyGrant {
        key,
        scope: EVERY_SCOPE,
        limit,
        tips,
        expires,
    }
}

fn authorise(grant: KeyGrant) -> TxBody {
    TxBody::Authorise {
        by: Authority::AccountKey,
        grant,
    }
}

fn add(owner: Owner) -> TxBody {
    TxBody::AddOwner { owner }
}

fn remove(owner: Owner) -> TxBody {
    TxBody::RemoveOwner { owner }
}

trait Owners {
    fn by(&self, account: AccountId, owner: (Owner, AccountId), body: TxBody) -> Item;
    fn run_by(&mut self, account: AccountId, owner: (Owner, AccountId), body: TxBody);
    fn refuse_by(
        &mut self,
        account: AccountId,
        owner: (Owner, AccountId),
        body: TxBody,
        why: Refusal,
    );
    fn owners(&self, account: AccountId) -> Vec<Owner>;
    fn pending(&self, account: AccountId) -> Option<Pending>;
    fn skip(&mut self, blocks: u64);
    fn written(&mut self, account: AccountId, owner: (Owner, AccountId));
    fn ceiling(&self) -> (Amount, Amount);
}

impl Owners for Chain {
    /// A transaction for `account` signed by `owner`, with the account's nonce as the state
    /// has it.
    fn by(&self, account: AccountId, (by, home): (Owner, AccountId), body: TxBody) -> Item {
        Item::Owner {
            by,
            home,
            tx: Tx {
                signer: account,
                nonce: self.nonce_of(account),
                body,
            },
        }
    }

    fn run_by(&mut self, account: AccountId, owner: (Owner, AccountId), body: TxBody) {
        let item = self.by(account, owner, body);
        self.ok(vec![item]);
    }

    /// An owner's transaction refused by its own rule. Asserts the exact refusal, and that
    /// nothing changed but the height, the account's nonce and its count in its lane.
    fn refuse_by(
        &mut self,
        account: AccountId,
        owner: (Owner, AccountId),
        body: TxBody,
        why: Refusal,
    ) {
        let play = matches!(body, TxBody::Enter { .. } | TxBody::Leave { .. });
        let before = self.s.clone();
        let item = self.by(account, owner, body);
        let effects = self.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
        let mut expected = before;
        expected.height += 1;
        let epoch = expected.epoch;
        let record = expected.accounts.get_mut(&account).expect("an account");
        record.nonce += 1;
        if !play {
            if record.lane.general_epoch != epoch {
                record.lane.general_epoch = epoch;
                record.lane.general = 0;
            }
            record.lane.general += 1;
        }
        assert_eq!(
            self.s, expected,
            "a refused owner's transaction changed more than the account's nonce and lane"
        );
    }

    /// The account's written owners.
    fn owners(&self, account: AccountId) -> Vec<Owner> {
        self.s
            .owner_set(&account)
            .map(|set| set.owners.clone())
            .unwrap_or_default()
    }

    fn pending(&self, account: AccountId) -> Option<Pending> {
        self.s.owner_set(&account).and_then(|set| set.pending)
    }

    fn skip(&mut self, blocks: u64) {
        for _ in 0..blocks {
            self.block(vec![]);
        }
    }

    /// Lets the account's waiting change come to hold and has `owner` write it down: the wait
    /// passes, and the owner's next transaction, which finds nothing left to cancel, does it.
    fn written(&mut self, account: AccountId, owner: (Owner, AccountId)) {
        self.skip(self.s.params.owner_wait_blocks);
        let item = self.by(account, owner, TxBody::CancelOwnerChange);
        let effects = self.block(vec![item]);
        assert_eq!(
            effects,
            vec![Effect::Refused {
                item: 0,
                why: Refusal::NothingPending
            }]
        );
        assert_eq!(self.pending(account), None);
    }

    /// The most a passkey may grant at once: the daily limit and the tip allowance.
    fn ceiling(&self) -> (Amount, Amount) {
        let lowest = self.s.buy_in(0).expect("a lowest tier");
        let p = &self.s.params;
        (
            lowest * Amount::from(p.prompt_limit_buy_ins),
            lowest * Amount::from(p.prompt_tips_buy_ins),
        )
    }
}

/// The account's own key, through the owner's form.
fn own(account: AccountId) -> (Owner, AccountId) {
    (Owner::Key(account.0), account)
}

/// The passkey account `account` is named by.
fn named(account: AccountId) -> (Owner, AccountId) {
    (passkey(account.0[0]).0, account)
}

#[test]
fn an_account_is_owned_by_the_one_it_is_named_by_until_it_writes_its_owners_down() {
    let mut c = chain();
    // The key it is named by signs in either form.
    c.run(u(1), transfer(u(2), MINE));
    c.run_by(u(1), own(u(1)), transfer(u(2), MINE));
    // An account named by a passkey: the node says the passkey's home is the account.
    let grant = grant(k(1), MINE, 0, c.s.height + 10);
    c.run_by(u(3), named(u(3)), authorise(grant));
    assert!(c.s.keys.get(&u(3)).unwrap().get(&k(1)).is_some());
    // Nothing was written down: the account has no set, and its owner is still the named one.
    assert!(c.s.owner_set(&u(1)).is_none() && c.s.owner_set(&u(3)).is_none());
    // Anyone else's key or passkey is nobody here, and changes nothing at all.
    for stranger in [plain(1), passkey(1), own(u(2)), named(u(2))] {
        let item = c.by(u(1), stranger, transfer(u(2), MINE));
        c.refuse_item(item, Refusal::NotOwner);
    }
}

#[test]
fn an_owners_transaction_spends_the_accounts_nonce_so_none_replays() {
    let mut c = chain();
    let first = c.by(u(1), own(u(1)), transfer(u(2), MINE));
    let nonce = c.nonce_of(u(1));
    c.ok(vec![first.clone()]);
    assert_eq!(c.nonce_of(u(1)), nonce + 1);
    // The same bytes again: the nonce has passed.
    c.refuse_item(first, Refusal::BadNonce);
    // The account's own form and the owner's form count on the one nonce.
    c.run(u(1), transfer(u(2), MINE));
    assert_eq!(c.nonce_of(u(1)), nonce + 2);
    let stale = Item::Owner {
        by: Owner::Key(u(1).0),
        home: u(1),
        tx: Tx {
            signer: u(1),
            nonce: nonce + 1,
            body: transfer(u(2), MINE),
        },
    };
    c.refuse_item(stale, Refusal::BadNonce);
}

#[test]
fn an_added_owner_waits_and_then_owns() {
    let mut c = chain();
    let phrase = plain(1);
    c.run(u(1), add(phrase.0));
    let lands = c.s.height + WAIT;
    assert_eq!(c.owners(u(1)), vec![Owner::Key(u(1).0)]);
    assert_eq!(
        c.pending(u(1)),
        Some(Pending {
            change: OwnerChange::Add(phrase.0),
            lands,
            by: Owner::Key(u(1).0),
        })
    );
    // Until the block at `lands` it is nobody.
    while c.s.height + 1 < lands {
        let item = c.by(u(1), phrase, transfer(u(2), MINE));
        c.refuse_item(item, Refusal::NotOwner);
    }
    // In the block at `lands` it owns, and its first transaction writes it down.
    assert_eq!(c.s.height + 1, lands);
    c.run_by(u(1), phrase, transfer(u(2), MINE));
    assert_eq!(c.owners(u(1)), vec![Owner::Key(u(1).0), phrase.0]);
    assert_eq!(c.pending(u(1)), None);
    // The first owner still owns.
    c.run(u(1), transfer(u(2), MINE));
}

#[test]
fn one_change_waits_at_a_time() {
    let mut c = chain();
    c.run(u(1), add(plain(1).0));
    c.refuse_tx(u(1), add(plain(2).0), Refusal::OwnerPending);
    let later = TxBody::AuthoriseLater {
        grant: grant(k(1), 1_000 * MINE, 0, c.s.height + WAIT + 100),
    };
    c.refuse_tx(u(1), later, Refusal::OwnerPending);
    // Removing waits its turn too, once there is a second owner to remove.
    c.skip(WAIT);
    c.run(u(1), add(plain(2).0));
    c.refuse_tx(u(1), remove(plain(1).0), Refusal::OwnerPending);
}

#[test]
fn an_owner_is_added_once() {
    let mut c = chain();
    // The owner the account is named by is already one.
    c.refuse_tx(u(1), add(Owner::Key(u(1).0)), Refusal::OwnerExists);
    c.refuse_by(u(3), named(u(3)), add(named(u(3)).0), Refusal::OwnerExists);
    c.run(u(1), add(plain(1).0));
    c.written(u(1), own(u(1)));
    c.refuse_tx(u(1), add(plain(1).0), Refusal::OwnerExists);
}

#[test]
fn an_account_has_at_most_six_owners() {
    let mut c = chain();
    assert_eq!(c.s.params.owners_most, 6);
    for n in 1..=5 {
        c.run(u(1), add(plain(n).0));
        c.written(u(1), own(u(1)));
    }
    c.refuse_tx(u(1), add(plain(6).0), Refusal::OwnersFull);
    assert_eq!(c.owners(u(1)).len(), 6);
    // One removed makes room.
    c.run(u(1), remove(plain(5).0));
    c.skip(WAIT);
    c.run(u(1), add(plain(6).0));
}

#[test]
fn a_removed_owner_signs_until_the_wait_is_over_and_nothing_after() {
    let mut c = chain();
    let phrase = plain(1);
    c.run(u(1), add(phrase.0));
    c.skip(WAIT);
    c.run(u(1), remove(phrase.0));
    let lands = c.s.height + WAIT;
    // It is still an owner while the change waits.
    while c.s.height + 1 < lands {
        c.run_by(u(1), phrase, transfer(u(2), MINE / 100));
    }
    // From the block at `lands` it is nobody, though nothing has written the change down.
    assert!(c.pending(u(1)).is_some());
    let item = c.by(u(1), phrase, transfer(u(2), MINE));
    c.refuse_item(item, Refusal::NotOwner);
    // The remaining owner's next transaction writes it down.
    c.run(u(1), transfer(u(2), MINE));
    assert_eq!(c.owners(u(1)), vec![Owner::Key(u(1).0)]);
    assert_eq!(c.pending(u(1)), None);
}

#[test]
fn an_owner_that_is_not_one_cannot_be_removed() {
    let mut c = chain();
    c.refuse_tx(u(1), remove(plain(1).0), Refusal::NoSuchOwner);
    c.run(u(1), add(plain(1).0));
    // One that is still waiting to be added is not one yet. This is asked before whether a
    // change waits.
    c.refuse_tx(u(1), remove(plain(1).0), Refusal::NoSuchOwner);
}

#[test]
fn the_last_owner_cannot_be_removed() {
    let mut c = chain();
    // The one an account is named by, while it is the only one.
    c.refuse_tx(u(1), remove(Owner::Key(u(1).0)), Refusal::LastOwner);
    c.refuse_by(u(3), named(u(3)), remove(named(u(3)).0), Refusal::LastOwner);
    // Two owners: one goes, and then the other is the last.
    let phrase = plain(1);
    c.run(u(1), add(phrase.0));
    c.skip(WAIT);
    c.run_by(u(1), phrase, remove(Owner::Key(u(1).0)));
    c.written(u(1), phrase);
    c.refuse_by(u(1), phrase, remove(phrase.0), Refusal::LastOwner);
    assert_eq!(c.owners(u(1)), vec![phrase.0]);
}

#[test]
fn any_owner_cancels_a_waiting_change_and_only_a_waiting_one() {
    let mut c = chain();
    c.refuse_tx(u(1), TxBody::CancelOwnerChange, Refusal::NothingPending);
    let phrase = plain(1);
    c.run(u(1), add(phrase.0));
    c.run(u(1), TxBody::CancelOwnerChange);
    assert_eq!(c.pending(u(1)), None);
    c.skip(WAIT);
    let item = c.by(u(1), phrase, transfer(u(2), MINE));
    c.refuse_item(item, Refusal::NotOwner);
    // A removal is cancelled by the owner that asked for it.
    c.run(u(1), add(phrase.0));
    c.written(u(1), own(u(1)));
    c.run(u(1), remove(phrase.0));
    c.run(u(1), TxBody::CancelOwnerChange);
    c.skip(WAIT);
    c.run_by(u(1), phrase, transfer(u(2), MINE));
    // A change whose wait is over has happened: there is nothing to cancel.
    c.run(u(1), add(plain(2).0));
    c.written(u(1), own(u(1)));
    c.refuse_tx(u(1), TxBody::CancelOwnerChange, Refusal::NothingPending);
    assert_eq!(c.owners(u(1)).len(), 3);
}

#[test]
fn the_key_an_account_is_named_by_signs_nothing_once_it_is_not_an_owner() {
    let mut c = chain();
    let phrase = plain(1);
    c.run(u(1), add(phrase.0));
    c.skip(WAIT);
    c.run_by(u(1), phrase, remove(Owner::Key(u(1).0)));
    c.skip(WAIT);
    // In its own form and in the owner's form alike.
    let own_form = c.tx(u(1), transfer(u(2), MINE));
    c.refuse_item(own_form, Refusal::NotOwner);
    let owner_form = c.by(u(1), own(u(1)), transfer(u(2), MINE));
    c.refuse_item(owner_form, Refusal::NotOwner);
    let before = c.mine_of(u(1));
    c.run_by(u(1), phrase, transfer(u(2), MINE));
    assert_eq!(c.mine_of(u(1)), before - MINE);
}

#[test]
fn a_passkey_grants_a_session_key_only_inside_the_ceilings() {
    let mut c = chain();
    let (limit, tips) = c.ceiling();
    // The page's own terms (`client/src/shell/wallet.ts` and `session.ts`, the owner's 10,000 MINE
    // a day of 2026-11-15): 10,000 lowest buy-ins a day and 2 of tips. A passkey must be able to
    // grant them at once, or no fresh account's session key ever signs.
    assert_eq!((limit, tips), (10_000 * MINE, 2 * MINE));
    let who = u(3);
    let last = |c: &Chain| c.s.height + 1 + PROMPT_LIFE;
    // Exactly at every ceiling.
    let at = grant(k(1), limit, tips, last(&c));
    c.run_by(who, named(who), authorise(at));
    // One unit over the limit, one over the tips, one block over the life.
    let over = grant(k(2), limit + 1, tips, last(&c));
    c.refuse_by(who, named(who), authorise(over), Refusal::OverCeiling);
    let over = grant(k(2), limit, tips + 1, last(&c));
    c.refuse_by(who, named(who), authorise(over), Refusal::OverCeiling);
    let over = grant(k(2), limit, tips, last(&c) + 1);
    c.refuse_by(who, named(who), authorise(over), Refusal::OverCeiling);
    // New terms for a key it already has are held to the same ceilings.
    let over = grant(k(1), limit + 1, tips, last(&c));
    c.refuse_by(who, named(who), authorise(over), Refusal::OverCeiling);
    assert!(c.s.keys.get(&who).unwrap().get(&k(2)).is_none());
    // A plain key could send the MINE away itself, and grants any terms at once.
    let wide = grant(k(2), Amount::MAX, Amount::MAX, c.s.height + 900);
    c.run(u(1), authorise(wide));
    // So does a plain key that is an added owner of the passkey's account.
    let phrase = plain(1);
    c.run_by(who, named(who), add(phrase.0));
    c.skip(WAIT);
    let wide = grant(k(2), Amount::MAX, Amount::MAX, c.s.height + 900);
    c.run_by(who, phrase, authorise(wide));
    // And a passkey added to a plain key's account is held to the ceilings there.
    let device = passkey(1);
    c.run(u(1), add(device.0));
    c.written(u(1), device);
    let over = grant(k(3), limit + 1, 0, last(&c));
    c.refuse_by(u(1), device, authorise(over), Refusal::OverCeiling);
}

#[test]
fn a_passkey_can_authorise_a_permanent_session_key_inside_spend_ceilings() {
    let mut c = chain();
    let (limit, tips) = c.ceiling();
    let who = u(3);
    let me = named(who);

    // Passkey grants `expires == 0` (permanent until revoked) within limit and tips ceilings.
    let perm = grant(k(1), limit, tips, 0);
    c.run_by(who, me, authorise(perm));
    assert_eq!(c.s.keys[&who].get(&k(1)).unwrap().expires, 0);

    // Spend and tip ceilings still apply even when `expires == 0`.
    let over_limit = grant(k(2), limit + 1, tips, 0);
    c.refuse_by(who, me, authorise(over_limit), Refusal::OverCeiling);
    let over_tips = grant(k(2), limit, tips + 1, 0);
    c.refuse_by(who, me, authorise(over_tips), Refusal::OverCeiling);

    // Non-zero expiry over `prompt_life_blocks` is still rejected with `OverCeiling`.
    let over_life = grant(k(2), limit, tips, c.s.height + 1 + PROMPT_LIFE + 1);
    c.refuse_by(who, me, authorise(over_life), Refusal::OverCeiling);

    // Permanent passkey-granted session key signs cleanly 10 billion blocks later.
    let far_future = c.s.height + 10_000_000_000;
    assert_eq!(c.s.key_may(&who, &k(1), PLAY, far_future), Ok(()));
    c.s.height = far_future;
    c.ok(vec![Item::Session {
        key: k(1),
        tx: Tx {
            signer: who,
            nonce: 0,
            body: transfer(u(2), MINE),
        },
    }]);

    // Explicit revocation immediately invalidates the permanent key.
    c.run_by(
        who,
        me,
        TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: k(1),
        },
    );
    assert_eq!(
        c.s.key_may(&who, &k(1), PLAY, c.s.height + 1),
        Err(Refusal::NoSuchKey)
    );
    c.refuse_item(
        Item::Session {
            key: k(1),
            tx: Tx {
                signer: who,
                nonce: 1,
                body: transfer(u(2), MINE),
            },
        },
        Refusal::NoSuchKey,
    );

    // AuthoriseLater also supports permanent (`expires == 0`) terms above prompt ceilings.
    let wide_perm = grant(k(3), limit + 50 * MINE, tips + 5 * MINE, 0);
    c.run_by(who, me, TxBody::AuthoriseLater { grant: wide_perm });
    c.skip(WAIT);
    assert_eq!(c.s.key_may(&who, &k(3), PLAY, c.s.height + 10_000_000_000), Ok(()));
    c.ok(vec![Item::Session {
        key: k(3),
        tx: Tx {
            signer: who,
            nonce: 1,
            body: transfer(u(2), tips + MINE),
        },
    }]);
    assert_eq!(c.s.keys[&who].get(&k(3)).unwrap().expires, 0);
}

#[test]
fn a_passkey_signs_only_what_is_bounded_or_delayed() {
    let mut c = chain();
    c.open_staking();
    let who = u(3);
    let me = named(who);
    let before = c.mine_of(who);
    let refused = [
        transfer(u(2), MINE),
        send_embers(u(2), 1),
        TxBody::Invite {
            to: mine_kernel::testkit::id(250),
            amount: MINE,
        },
        enter(LOWEST),
        TxBody::Leave { lobby: LOWEST },
        swap(Asset::Mine, MINE, 0),
        TxBody::SetWaiting {
            sell: Asset::Mine,
            amount: MINE,
            min_out: 1,
            then_stake: false,
        },
        TxBody::CancelWaiting,
        // The forward: a passkey may not do there what it may not do with a swap.
        TxBody::FwdOpen {
            side: mine_kernel::Side::Buy,
            mine: MINE,
            least: 0,
        },
        TxBody::FwdClose {
            side: mine_kernel::Side::Buy,
            shares: 1,
            least: 0,
        },
        TxBody::FwdClaim,
        TxBody::Delegate {
            key: k(5),
            budget: MINE,
            expires_epoch: c.s.epoch + 5,
            agent_bps: 0,
        },
        TxBody::Revoke { key: k(5) },
        TxBody::Instruct(Instructions {
            win_send_bps: 10_000,
            win_send_to: Some(u(2)),
            ..Instructions::default()
        }),
        // A stake that names a term, and the two that fix one.
        TxBody::Stake {
            amount: MINE,
            months: 1,
        },
        TxBody::ChooseTerm { months: 48 },
        TxBody::ExtendLock { months: 48 },
        TxBody::FaucetGrant {
            to: u(2),
            daily: false,
        },
    ];
    for body in refused {
        c.refuse_by(who, me, body, Refusal::NeedsKey);
    }
    assert_eq!(c.mine_of(who), before);
    // A stake with no term and a notice to unstake bind the account to nothing.
    c.run_by(
        who,
        me,
        TxBody::Stake {
            amount: MINE,
            months: 0,
        },
    );
    c.run_by(who, me, TxBody::Unstake { amount: MINE });
    // A revocation, a change of owners and its cancelling are the owner's own business.
    let at = grant(k(1), MINE, 0, c.s.height + 10);
    c.run_by(who, me, authorise(at));
    c.run_by(
        who,
        me,
        TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: k(1),
        },
    );
    c.run_by(who, me, add(plain(1).0));
    c.run_by(who, me, TxBody::CancelOwnerChange);
}

#[test]
fn a_grant_over_the_ceilings_waits_and_any_owner_may_cancel_it() {
    let mut c = chain();
    let who = u(3);
    let me = named(who);
    let lands = c.s.height + 1 + WAIT;
    let wide = grant(k(1), 1_000 * MINE, 50 * MINE, lands + 900);
    c.run_by(who, me, TxBody::AuthoriseLater { grant: wide });
    assert_eq!(
        c.pending(who),
        Some(Pending {
            change: OwnerChange::Grant(wide),
            lands,
            by: me.0,
        })
    );
    let spend = || Item::Session {
        key: k(1),
        tx: Tx {
            signer: who,
            nonce: 0,
            body: transfer(u(2), 10 * MINE),
        },
    };
    // Until the block at `lands` the key is nobody's, and the node is told so.
    while c.s.height + 1 < lands {
        assert_eq!(
            c.s.key_may(&who, &k(1), 0, c.s.height + 1),
            Err(Refusal::NoSuchKey)
        );
        let item = spend();
        c.refuse_item(item, Refusal::NoSuchKey);
    }
    // In the block at `lands` it signs, on the terms that waited: a tip no ceiling allows.
    assert_eq!(c.s.key_may(&who, &k(1), 0, lands), Ok(()));
    let item = spend();
    c.ok(vec![item]);
    let live = *c.s.keys.get(&who).unwrap().get(&k(1)).unwrap();
    assert_eq!(
        (live.limit, live.tips, live.expires, live.tipped),
        (1_000 * MINE, 50 * MINE, lands + 900, 10 * MINE)
    );
    assert_eq!(c.pending(who), None);

    // Cancelled, it never holds.
    let lands = c.s.height + 1 + WAIT;
    let wide = grant(k(2), 1_000 * MINE, 0, lands + 900);
    c.run_by(who, me, TxBody::AuthoriseLater { grant: wide });
    c.run_by(who, me, TxBody::CancelOwnerChange);
    c.skip(WAIT);
    assert_eq!(
        c.s.key_may(&who, &k(2), 0, c.s.height + 1),
        Err(Refusal::NoSuchKey)
    );

    // Its expiry counts from the height it holds at: not at or before it, and no further ahead
    // than a key may live.
    let life = c.s.params.key_life_blocks;
    for past in [0, life + 1] {
        let lands = c.s.height + 1 + WAIT;
        let bad = grant(k(2), MINE, 0, lands + past);
        c.refuse_by(
            who,
            me,
            TxBody::AuthoriseLater { grant: bad },
            Refusal::BadKey,
        );
    }
    let itself = grant(who, MINE, 0, c.s.height + 1 + WAIT + 10);
    c.refuse_by(
        who,
        me,
        TxBody::AuthoriseLater { grant: itself },
        Refusal::BadKey,
    );
}

#[test]
fn a_session_key_changes_no_owner() {
    let mut c = chain();
    let wide = grant(k(1), Amount::MAX, Amount::MAX, c.s.height + 900);
    c.run(u(1), authorise(wide));
    c.run(u(1), add(plain(1).0));
    let before = c.s.owner_set(&u(1)).cloned();
    let asks = [
        add(Owner::Key(k(1).0)),
        remove(Owner::Key(u(1).0)),
        TxBody::CancelOwnerChange,
        TxBody::AuthoriseLater {
            grant: grant(k(2), MINE, 0, c.s.height + WAIT + 50),
        },
    ];
    for (nonce, body) in asks.into_iter().enumerate() {
        let item = Item::Session {
            key: k(1),
            tx: Tx {
                signer: u(1),
                nonce: nonce as u64,
                body,
            },
        };
        let effects = c.block(vec![item]);
        assert_eq!(
            effects,
            vec![Effect::Refused {
                item: 0,
                why: Refusal::NotOwner
            }]
        );
        assert_eq!(c.s.owner_set(&u(1)).cloned(), before);
    }
}

#[test]
fn a_project_key_has_the_one_owner_it_is_named_by() {
    let mut c = chain();
    for key in [treasury(), faucet_operator(), bot(0), fleet(0)] {
        if !c.s.accounts.contains_key(&key) {
            continue;
        }
        c.refuse_tx(key, add(plain(1).0), Refusal::NotAllowed);
        c.refuse_tx(key, remove(Owner::Key(key.0)), Refusal::NotAllowed);
        let later = TxBody::AuthoriseLater {
            grant: grant(k(1), MINE, 0, c.s.height + WAIT + 50),
        };
        c.refuse_tx(key, later, Refusal::NotAllowed);
        assert!(c.s.owner_set(&key).is_none());
    }
    assert!(c.s.accounts.contains_key(&treasury()));
}

#[test]
fn an_account_that_does_not_exist_has_no_owner_to_speak_for_it() {
    let mut c = chain();
    let nobody = mine_kernel::testkit::id(240);
    let item = c.by(nobody, named(nobody), add(plain(1).0));
    c.refuse_item(item, Refusal::NoAccount);
    let room = Lobby { tier: 0, room: 1 };
    let item = c.by(nobody, own(nobody), enter(room));
    c.refuse_item(item, Refusal::NoAccount);
}

#[test]
fn a_weaker_owner_neither_cancels_nor_displaces_a_strongers_change() {
    let mut c = chain();
    // Account 1: its own key, then a phrase's key, then two passkeys, in that order of strength.
    let (first, phrase, old, new) = (own(u(1)), plain(1), passkey(1), passkey(2));
    for owner in [phrase, old, new] {
        c.run(u(1), add(owner.0));
        c.written(u(1), first);
    }
    // No owner cancels its own removal, whoever asked for it and however strong it is.
    c.run_by(u(1), old, remove(first.0));
    c.refuse_by(u(1), first, TxBody::CancelOwnerChange, Refusal::Outranked);
    // (An owner that asked for its own removal may think again.)
    c.run_by(u(1), first, remove(first.0));
    c.run_by(u(1), first, TxBody::CancelOwnerChange);
    c.run_by(u(1), old, remove(first.0));
    // But a stronger owner puts its own change in the place of a weaker's.
    c.run_by(u(1), first, remove(old.0));
    assert_eq!(c.pending(u(1)).unwrap().by, first.0);
    // The weaker owners can neither cancel that nor take its place, by asking for anything.
    for weaker in [phrase, old, new] {
        c.refuse_by(u(1), weaker, TxBody::CancelOwnerChange, Refusal::Outranked);
        c.refuse_by(u(1), weaker, add(plain(3).0), Refusal::OwnerPending);
        c.refuse_by(u(1), weaker, remove(first.0), Refusal::OwnerPending);
    }
    // Nor does the owner that asked move its own by asking again: it cancels first.
    c.refuse_by(u(1), first, remove(new.0), Refusal::OwnerPending);
    c.written(u(1), first);
    assert_eq!(c.owners(u(1)), vec![first.0, phrase.0, new.0]);

    // A passkey never cancels a plain key's change, and a plain key cancels a passkey's.
    c.run_by(u(1), phrase, add(plain(4).0));
    c.refuse_by(u(1), new, TxBody::CancelOwnerChange, Refusal::Outranked);
    c.run_by(u(1), first, TxBody::CancelOwnerChange);
    c.run_by(u(1), new, add(passkey(3).0));
    c.run_by(u(1), phrase, TxBody::CancelOwnerChange);

    // Among owners of one kind: any of them stops an owner being added or a grant that waits,
    // so that any device can stop what a tricked tap asked for; a removal, only one at least
    // as strong as the one that asked.
    c.run_by(u(1), new, add(old.0));
    c.written(u(1), first);
    // The passkeys are now `new`, then `old`: the one written down earlier is the stronger.
    c.run_by(u(1), new, add(passkey(3).0));
    c.run_by(u(1), old, TxBody::CancelOwnerChange);
    c.run_by(u(1), new, remove(old.0));
    c.refuse_by(u(1), old, TxBody::CancelOwnerChange, Refusal::Outranked);
    c.run_by(u(1), new, TxBody::CancelOwnerChange);
    c.run_by(u(1), old, remove(new.0));
    c.refuse_by(u(1), new, TxBody::CancelOwnerChange, Refusal::Outranked);
    // The stronger passkey, whose removal it is, takes its place with a removal of its own.
    c.run_by(u(1), new, remove(old.0));
    c.written(u(1), new);
    assert_eq!(c.owners(u(1)), vec![first.0, phrase.0, new.0]);
}

#[test]
fn the_strongest_owner_has_a_small_allowance_of_its_own_for_removals_and_no_more() {
    let mut c = chain();
    let (first, thief) = (own(u(1)), plain(1));
    c.run(u(1), add(thief.0));
    c.written(u(1), first);
    let stolen = grant(k(9), MINE, 0, c.s.height + 900);
    c.run_by(u(1), thief, authorise(stolen));
    // A weaker owner spends the account's whole allowance of general transactions.
    // (What an account may send falls as it sends its MINE away: the allowance is asked each time.)
    while c.s.accounts.get(&u(1)).unwrap().lane.general < c.s.allowance_of(&u(1)) {
        c.run_by(u(1), thief, transfer(u(2), 1));
    }
    // Nothing else is sent for the account this epoch, by any owner, whatever it asks.
    for owner in [first, thief] {
        for body in [transfer(u(2), 1), add(plain(2).0)] {
            let item = c.by(u(1), owner, body);
            c.refuse_item(item, Refusal::AllowanceSpent);
        }
    }
    // The weaker owner's removals and cancellings are refused like the rest.
    for body in [remove(first.0), TxBody::CancelOwnerChange] {
        let item = c.by(u(1), thief, body);
        c.refuse_item(item, Refusal::AllowanceSpent);
    }
    // A session key the weaker owner authorised before the allowance ran out.
    assert!(c.s.keys.get(&u(1)).unwrap().get(&k(9)).is_some());
    // The strongest still removes it and cancels, from its spare allowance, which counts every
    // such transaction: one that changes something, and one that is refused and changes nothing.
    let spare = c.s.params.owner_spare_allowance;
    assert_eq!(spare, 8);
    let used = |c: &Chain| c.s.keys.get(&u(1)).unwrap().spare;
    c.run_by(u(1), first, remove(thief.0));
    c.run_by(u(1), first, TxBody::CancelOwnerChange);
    // And revokes the session key the weaker owner authorised: nobody who burns the account's
    // allowance can keep a key from being revoked.
    c.run_by(
        u(1),
        first,
        TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: k(9),
        },
    );
    assert!(c.s.keys.get(&u(1)).unwrap().get(&k(9)).is_none());
    assert_eq!(used(&c), 3);
    let general = c.s.accounts.get(&u(1)).unwrap().lane.general;
    while used(&c) < spare - 1 {
        // Nothing waits: refused, and counted.
        let before = used(&c);
        let item = c.by(u(1), first, TxBody::CancelOwnerChange);
        let effects = c.block(vec![item]);
        assert_eq!(
            effects,
            vec![Effect::Refused {
                item: 0,
                why: Refusal::NothingPending
            }]
        );
        assert_eq!(used(&c), before + 1);
    }
    c.run_by(u(1), first, remove(thief.0));
    assert_eq!(used(&c), spare);
    // The general count did not move, and the spare one is a cap: past it the strongest owner
    // is refused as anyone is, and nothing changes.
    assert_eq!(c.s.accounts.get(&u(1)).unwrap().lane.general, general);
    for body in [TxBody::CancelOwnerChange, remove(thief.0)] {
        let item = c.by(u(1), first, body);
        c.refuse_item(item, Refusal::AllowanceSpent);
    }
    // The removal that waits still comes to hold.
    c.skip(WAIT);
    assert!(!c.s.owns(&u(1), &thief.0, &thief.1, c.s.height + 1));
    // A new epoch begins both counts again.
    c.after(HOUR, vec![]);
    c.run_by(u(1), first, transfer(u(2), 1));
    // An account with one owner has no spare allowance at all.
    while c.s.accounts.get(&u(2)).unwrap().lane.general < c.s.allowance_of(&u(2)) {
        c.run(u(2), transfer(u(3), 1));
    }
    for body in [TxBody::CancelOwnerChange, remove(Owner::Key(u(2).0))] {
        let item = c.tx(u(2), body);
        c.refuse_item(item, Refusal::AllowanceSpent);
    }
}

#[test]
fn a_passkey_adds_to_a_stake_only_while_the_stake_has_no_term() {
    let mut c = chain();
    c.open_staking();
    let who = u(3);
    let me = named(who);
    let stake = |amount| TxBody::Stake { amount, months: 0 };
    c.run_by(who, me, stake(MINE));
    c.run_by(who, me, stake(MINE));
    // The stake comes to have a chosen term, as it does in the window, or a running lock, as
    // it does at the crossing: MINE added to it would be bound for as long. A passkey adds none.
    c.s.stakes.get_mut(&who).unwrap().months = 48;
    c.refuse_by(who, me, stake(MINE), Refusal::NeedsKey);
    c.s.stakes.get_mut(&who).unwrap().months = 0;
    c.s.stakes.get_mut(&who).unwrap().lock_end_day = c.s.day + 900;
    c.refuse_by(who, me, stake(MINE), Refusal::NeedsKey);
    assert_eq!(c.s.stakes.get(&who).unwrap().staked, 2 * MINE);
    // A plain key that owns the account still may: its holder sees what it signs.
    c.s.stakes.get_mut(&who).unwrap().lock_end_day = 0;
    c.run_by(who, me, stake(MINE));
}

#[test]
fn what_a_passkeys_keys_take_in_a_day_is_bounded_together_whatever_is_revoked_and_granted_again() {
    // A day long enough for everything below to happen inside one.
    let mut p = params();
    p.key_day_blocks = 400;
    // A ceiling the accounts' 250 MINE can reach: the rule is the day's sum, whatever its size.
    p.prompt_limit_buy_ins = 100;
    let mut c = Chain::new(p);
    c.open_tables();
    let players: Vec<(AccountId, u32)> = (1..=8).map(|n| (u(n), 1)).collect();
    c.fund(&players);
    let who = u(3);
    let me = named(who);
    let (limit, tips) = c.ceiling();
    let at_ceiling = |c: &Chain, key| grant(key, limit, tips, c.s.height + 1 + PROMPT_LIFE);
    let by_key = |c: &Chain, key: AccountId, body: TxBody| Item::Session {
        key,
        tx: Tx {
            signer: who,
            nonce: c
                .s
                .keys
                .get(&who)
                .and_then(|r| r.get(&key))
                .map_or(0, |k| k.nonce),
            body,
        },
    };
    let revoke = |key| TxBody::RevokeKey {
        by: Authority::AccountKey,
        key,
    };
    // The first key takes all the tips a prompt may grant, and most of the limit.
    let first = at_ceiling(&c, k(1));
    c.run_by(who, me, authorise(first));
    let item = by_key(&c, k(1), transfer(u(2), tips));
    c.ok(vec![item]);
    let item = by_key(&c, k(1), swap(Asset::Mine, limit - 10 * MINE, 0));
    c.ok(vec![item]);
    // Revoked, and another granted on the same terms: it begins at nothing of its own, and
    // still may take only what is left of the account's day.
    c.run_by(who, me, revoke(k(1)));
    let second = at_ceiling(&c, k(2));
    c.run_by(who, me, authorise(second));
    assert_eq!(c.s.keys.get(&who).unwrap().get(&k(2)).unwrap().spent, 0);
    let before = c.s.clone();
    for (body, why) in [
        (transfer(u(2), 1), Refusal::OverTips),
        (swap(Asset::Mine, 10 * MINE + 1, 0), Refusal::OverLimit),
    ] {
        let item = by_key(&c, k(2), body);
        let effects = c.block(vec![item]);
        assert_eq!(effects, vec![Effect::Refused { item: 0, why }]);
    }
    assert_eq!(c.mine_of(who), before.accounts.get(&who).unwrap().mine);
    let item = by_key(&c, k(2), swap(Asset::Mine, 10 * MINE, 0));
    c.ok(vec![item]);
    // New terms for the same key, and a third key beside it, change nothing.
    let again = at_ceiling(&c, k(2));
    c.run_by(who, me, authorise(again));
    let third = at_ceiling(&c, k(3));
    c.run_by(who, me, authorise(third));
    for key in [k(2), k(3)] {
        let item = by_key(&c, key, swap(Asset::Mine, 1, 0));
        let effects = c.block(vec![item]);
        assert_eq!(
            effects,
            vec![Effect::Refused {
                item: 0,
                why: Refusal::OverLimit
            }]
        );
    }
    assert_eq!(
        c.s.keys.get(&who).unwrap().prompted,
        mine_kernel::Prompted {
            day: c.s.key_day(),
            spent: limit,
            tipped: tips
        }
    );
    // The next day begins the account's count again.
    while c.s.key_day() == before.key_day() {
        c.block(vec![]);
    }
    let fresh = at_ceiling(&c, k(3));
    c.run_by(who, me, authorise(fresh));
    let item = by_key(&c, k(3), swap(Asset::Mine, MINE, 0));
    c.ok(vec![item]);
    // A key a plain key granted is that key's own affair: it is not counted with these.
    let wide = grant(k(5), 1_000 * MINE, 50 * MINE, c.s.height + 900);
    c.run(u(1), authorise(wide));
    let item = Item::Session {
        key: k(5),
        tx: Tx {
            signer: u(1),
            nonce: 0,
            body: swap(Asset::Mine, limit + MINE, 0),
        },
    };
    c.ok(vec![item]);
    assert_eq!(c.s.keys.get(&u(1)).unwrap().prompted.spent, 0);
}

#[test]
fn a_grant_that_waited_and_finds_the_ring_full_is_never_honoured() {
    let mut c = chain();
    let who = u(1);
    assert_eq!(c.s.params.keys_most, 4);
    let lands = c.s.height + 1 + WAIT;
    let waited = grant(k(9), 1_000 * MINE, 0, lands + 500);
    c.run(who, TxBody::AuthoriseLater { grant: waited });
    // Before it comes due the ring is filled.
    for n in 1..=4 {
        let fill = grant(k(n), MINE, 0, c.s.height + 900);
        c.run(who, authorise(fill));
    }
    c.skip(WAIT);
    assert!(c.s.height + 1 >= lands);
    // The node is told the key is nobody's, and its transaction changes nothing but the
    // waiting place, which is cleared.
    assert_eq!(
        c.s.key_may(&who, &k(9), 0, c.s.height + 1),
        Err(Refusal::NoSuchKey)
    );
    let item = Item::Session {
        key: k(9),
        tx: Tx {
            signer: who,
            nonce: 0,
            body: transfer(u(2), 1),
        },
    };
    let effects = c.block(vec![item]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::NoSuchKey
        }]
    );
    assert!(c.s.keys.get(&who).unwrap().get(&k(9)).is_none());
    assert_eq!(c.s.keys.get(&who).unwrap().keys.len(), 4);
}

/// The session-key review's one finding (`docs/build/reviews/session-key.md`): a key whose
/// waiting grant has landed holds from that height for what moves no money, and its first
/// counted transaction writes the grant into the ring — at the ring's floor. The node's
/// `next_nonce` reads the ring alone, where the unwritten grant names no key, so it told such
/// a key zero while the kernel waited for the floor (`chain/node/tests/keys.rs`,
/// `next_nonce_names_the_floor_of_a_grant_that_has_landed_but_is_not_written`).
#[test]
fn a_due_grants_first_counted_transaction_signs_at_the_floor_not_zero() {
    let mut c = chain();
    // A first key sends one counted transaction and is revoked: the floor is one.
    c.run(
        u(1),
        authorise(grant(k(1), 10 * MINE, 5 * MINE, c.s.height + 100)),
    );
    let item = Item::Session {
        key: k(1),
        tx: Tx {
            signer: u(1),
            nonce: 0,
            body: transfer(u(2), MINE),
        },
    };
    c.ok(vec![item]);
    c.run(
        u(1),
        TxBody::RevokeKey {
            by: Authority::AccountKey,
            key: k(1),
        },
    );
    assert_eq!(c.s.keys[&u(1)].floor, 1);
    // A grant of another key waits the owners' wait.
    let lands = c.s.height + 1 + WAIT;
    let wide = grant(k(2), 10 * MINE, 5 * MINE, lands + 900);
    c.run_by(u(1), own(u(1)), TxBody::AuthoriseLater { grant: wide });
    assert_eq!(
        c.pending(u(1)),
        Some(Pending {
            change: OwnerChange::Grant(wide),
            lands,
            by: Owner::Key(u(1).0),
        })
    );
    while c.s.height + 1 < lands {
        c.block(vec![]);
    }
    assert_eq!(c.s.height + 1, lands);
    // In the block at `lands` it holds for what moves no money (`key_may`, which the node
    // asks): the node says it may sign. The ring does not have it, so `next_nonce` — which
    // asked `ring.get` — said its nonce was zero.
    assert_eq!(c.s.key_may(&u(1), &k(2), 0, lands), Ok(()));
    assert!(c.s.keys[&u(1)].get(&k(2)).is_none());
    // At zero it is refused: the settle that ran first wrote the grant at the floor, and the
    // kernel asks the nonce the floor gives.
    let item = Item::Session {
        key: k(2),
        tx: Tx {
            signer: u(1),
            nonce: 0,
            body: transfer(u(2), MINE),
        },
    };
    let effects = c.block(vec![item]);
    assert_eq!(
        effects,
        vec![Effect::Refused {
            item: 0,
            why: Refusal::BadNonce
        }]
    );
    let ring = &c.s.keys[&u(1)];
    assert_eq!(ring.get(&k(2)).map(|live| live.nonce), Some(1));
    assert_eq!(c.pending(u(1)), None);
    // At the floor it signs, on the terms that waited.
    let item = Item::Session {
        key: k(2),
        tx: Tx {
            signer: u(1),
            nonce: 1,
            body: transfer(u(2), MINE),
        },
    };
    c.ok(vec![item]);
    assert_eq!(
        c.s.keys[&u(1)].get(&k(2)).map(|live| live.tipped),
        Some(MINE)
    );
}
