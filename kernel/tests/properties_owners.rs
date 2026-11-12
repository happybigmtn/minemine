//! Owners over long random sequences (`docs/build/WALLET.md`, "What is proven").
//!
//! The generator adds and removes owners, cancels waiting changes, asks for session keys at
//! once and after the wait, and signs through owners' proofs: the owner an account is named
//! by, added plain keys and passkeys, and owners that are not the account's at all. One
//! ordinary account is named by a passkey.
//!
//! Each generated block is applied one item a block, so that what changed in a block is what
//! its one item did.

use std::collections::BTreeSet;

use mine_kernel::invariants::{check_block, issued_mine, total_mine};
use mine_kernel::testkit::{block, home_of, named, quick_params, Script};
use mine_kernel::{
    apply, AccountId, BlockInputs, Effect, Item, Owner, Params, Refusal, State, TxBody,
};
use proptest::collection::vec;
use proptest::prelude::*;

/// Who owns an account in the block at `height`: its written owners, or the one it is named by.
fn owners(s: &State, account: &AccountId, height: u64) -> Vec<Owner> {
    s.owner_set(account)
        .map_or_else(|| vec![named(*account)], |set| set.at(height))
}

/// What a run saw.
#[derive(Default, Debug)]
struct Seen {
    /// Owners' transactions carried out, and those of them a passkey signed.
    carried: u64,
    by_passkey: u64,
    /// Changes of owners that came to hold.
    landed: u64,
    /// Every refusal an owner's transaction met.
    refusals: BTreeSet<String>,
    /// An account with no owner, now or once its waiting change holds.
    ownerless: Option<(u64, AccountId)>,
    /// An item that was not the account's owner's and changed who owns it or what waits.
    changed_by_other: Option<u64>,
    /// A change that held sooner than the wait after it was asked for.
    early: Option<u64>,
    /// A transaction that was carried out for a signer that did not own the account.
    forged: Option<u64>,
    /// A passkey carried out something it may not sign, or a grant over a ceiling.
    overreach: Option<u64>,
    /// A block after which MINE in existence was not what was issued.
    unbalanced: Option<u64>,
}

fn run(params: Params, data: &[u8], most_blocks: usize) -> Seen {
    let wait = params.owner_wait_blocks;
    let mut state = State::genesis(params).expect("the generator's parameters are valid");
    let mut g = Script::new(data);
    let mut seen = Seen::default();
    // The height each account's waiting change was first seen at.
    let mut asked: std::collections::BTreeMap<AccountId, (mine_kernel::Pending, u64)> =
        Default::default();
    let mut blocks = 0;
    while !g.done() && blocks < most_blocks {
        let made = block(&mut g, &state);
        blocks += 1;
        let mut beacon = made.beacon;
        let mut items: Vec<Option<Item>> = made.items.into_iter().map(Some).collect();
        if items.is_empty() {
            items.push(None);
        }
        for item in items {
            let inputs = BlockInputs {
                height: state.height + 1,
                time_ms: made.time_ms.max(state.time_ms),
                beacon: beacon.take(),
                items: item.into_iter().collect(),
            };
            let (next, effects) = apply(&state, &inputs);
            check_block(&state, &next, &effects)
                .unwrap_or_else(|breach| panic!("{breach:?} at {}", inputs.height));
            let height = next.height;
            if total_mine(&next) != issued_mine(&next) {
                seen.unbalanced = Some(height);
            }
            let refused = effects.iter().find_map(|e| match e {
                Effect::Refused { why, .. } => Some(*why),
                _ => None,
            });
            // Who signed as an owner of which account, if the item is an owner's.
            let signed = match inputs.items.as_slice() {
                [Item::Tx(tx)] => Some((tx, Owner::Key(tx.signer.0), tx.signer)),
                [Item::Owner { by, home, tx }] => Some((tx, *by, *home)),
                _ => None,
            };
            if let Some((tx, by, home)) = signed {
                let was_owner = state.accounts.contains_key(&tx.signer)
                    && match state.owner_set(&tx.signer) {
                        None => home == tx.signer,
                        Some(set) => set.at(height).contains(&by),
                    };
                assert_eq!(home, home_of(&by), "the generator names an owner's home");
                match refused {
                    Some(why) => {
                        if matches!(inputs.items[0], Item::Owner { .. }) {
                            seen.refusals.insert(format!("{why:?}"));
                        }
                    }
                    None => {
                        if !was_owner {
                            seen.forged = Some(height);
                        }
                        if matches!(inputs.items[0], Item::Owner { .. }) {
                            seen.carried += 1;
                        }
                        if let Owner::Passkey(_) = by {
                            seen.by_passkey += 1;
                            let p = &state.params;
                            let lowest = state.buy_in(0).unwrap_or(0);
                            let fine = match &tx.body {
                                TxBody::Authorise { grant, .. } => {
                                    grant.limit <= lowest * u128::from(p.prompt_limit_buy_ins)
                                        && grant.tips <= lowest * u128::from(p.prompt_tips_buy_ins)
                                        && grant.expires <= height + p.prompt_life_blocks
                                }
                                TxBody::RevokeKey { .. }
                                | TxBody::AddOwner { .. }
                                | TxBody::RemoveOwner { .. }
                                | TxBody::CancelOwnerChange
                                | TxBody::AuthoriseLater { .. }
                                | TxBody::Stake { months: 0, .. }
                                | TxBody::Unstake { .. } => true,
                                _ => false,
                            };
                            if !fine {
                                seen.overreach = Some(height);
                            }
                        }
                    }
                }
            }
            // Only an owner's own transaction that spent the account's nonce changes an
            // account's owners or what waits. A session key's transaction may write down a waiting grant for that
            // key whose height has come, and nothing else.
            // (A transaction refused by its own rule has spent the account's nonce, and by then
            // has written down a waiting change whose height had come.)
            let nonce = |s: &State, who: &AccountId| s.accounts.get(who).map(|a| a.nonce);
            let actor = signed
                .map(|(tx, ..)| tx.signer)
                .filter(|who| nonce(&state, who) != nonce(&next, who));
            let session = match inputs.items.as_slice() {
                [Item::Session { tx, .. }] => Some(tx.signer),
                _ => None,
            };
            for (account, _) in next.keys.iter() {
                let (was, now) = (state.owner_set(account), next.owner_set(account));
                if was == now || actor == Some(*account) {
                    continue;
                }
                let only_a_due_grant = session == Some(*account)
                    && was.zip(now).is_some_and(|(was, now)| {
                        was.owners == now.owners
                            && now.pending.is_none()
                            && matches!(
                                was.pending,
                                Some(mine_kernel::Pending {
                                    change: mine_kernel::OwnerChange::Grant(_),
                                    lands
                                }) if lands <= height
                            )
                    });
                if !only_a_due_grant {
                    seen.changed_by_other = Some(height);
                }
            }
            for (account, _) in next.accounts.iter() {
                // An owner now, and an owner once whatever waits has come to hold.
                if owners(&next, account, height).is_empty()
                    || owners(&next, account, u64::MAX).is_empty()
                {
                    seen.ownerless = Some((height, *account));
                }
                // Who owns the account changes only `wait` blocks after it was asked.
                if owners(&state, account, state.height) != owners(&next, account, height) {
                    seen.landed += 1;
                    let waited = asked
                        .get(account)
                        .is_some_and(|(_, at)| height >= at + wait);
                    if !waited {
                        seen.early = Some(height);
                    }
                }
                match next.owner_set(account).and_then(|set| set.pending) {
                    Some(pending) => {
                        let first = asked.get(account).is_none_or(|(p, _)| *p != pending);
                        if first {
                            asked.insert(*account, (pending, height));
                        }
                    }
                    None => {
                        asked.remove(account);
                    }
                }
            }
            state = next;
        }
    }
    seen
}

/// The generator's shortened parameters, with the wait lengthened to suit one item a block.
fn params() -> Params {
    let mut p = quick_params();
    p.key_day_blocks = 150;
    p.key_life_blocks = 3_000;
    p.owner_wait_blocks = 120;
    p.prompt_life_blocks = 600;
    p
}

fn scripts(most: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..most)
}

fn sound(seen: &Seen) -> Result<(), String> {
    let ok = seen.ownerless.is_none()
        && seen.changed_by_other.is_none()
        && seen.early.is_none()
        && seen.forged.is_none()
        && seen.overreach.is_none()
        && seen.unbalanced.is_none();
    if ok {
        Ok(())
    } else {
        Err(format!("{seen:?}"))
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, max_shrink_iters: 2_000, failure_persistence: None,
        ..ProptestConfig::default() })]

    /// Through any sequence of anything the chain does: every account has an owner, now and
    /// once its waiting change holds; nothing but a transaction of an account's own owner
    /// changes its owners or what waits, a session key's least of all; a change holds no sooner
    /// than the wait after it was asked for; nothing is carried out for a signer that does not
    /// own the account; a passkey carries out only what it may, inside the ceilings; and MINE in
    /// existence is what was issued less what was burned.
    #[test]
    fn owners_change_only_by_their_own_act_after_the_wait_and_never_to_none(data in scripts(60_000)) {
        let seen = run(params(), &data, 20_000);
        prop_assert!(sound(&seen).is_ok(), "{:?}", seen);
    }
}

/// The property is only worth its name if scripts make owners act: over seeded scripts,
/// thousands of owners' transactions are carried out, passkeys' among them, changes of owners
/// come to hold, and every refusal an owner can meet is met.
#[test]
fn the_scripts_drive_owners_through_every_rule() {
    let mut seed = 0x0a17_c3e5_44d2_9b61u64;
    let mut all = Seen::default();
    for _ in 0..200 {
        let data: Vec<u8> = (0..60_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let seen = run(params(), &data, 20_000);
        sound(&seen).unwrap();
        all.carried += seen.carried;
        all.by_passkey += seen.by_passkey;
        all.landed += seen.landed;
        all.refusals.extend(seen.refusals);
    }
    println!(
        "carried {}, by a passkey {}, changes that came to hold {}, refusals {:?}",
        all.carried, all.by_passkey, all.landed, all.refusals
    );
    assert!(all.carried > 3_000 && all.by_passkey > 300 && all.landed > 300);
    for why in [
        Refusal::NotOwner,
        Refusal::BadNonce,
        Refusal::OverCeiling,
        Refusal::NeedsKey,
        Refusal::OwnerPending,
        Refusal::OwnerExists,
        Refusal::NoSuchOwner,
        Refusal::OwnersFull,
        Refusal::LastOwner,
        Refusal::NothingPending,
        Refusal::BadKey,
    ] {
        assert!(
            all.refusals.contains(&format!("{why:?}")),
            "no owner's transaction was refused with {why:?}"
        );
    }
}
