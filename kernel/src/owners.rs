//! Owners: who speaks for a whole account (GDD 11, "Keys"; `docs/build/WALLET.md`).
//!
//! An account begins with one owner, the one it is named by: the ed25519 key its 32 bytes are,
//! or the passkey whose public key hashes to them. It may come to have more: a secret phrase's
//! key, an exported key, a second device's passkey. Owners authorise and revoke session keys
//! (`keys.rs`) and change the owners.
//!
//! Two rules carry the safety of an owner that signs by a prompt which does not show what is
//! signed:
//!
//! - **A change of owners waits.** An owner added or removed holds only `owner_wait_blocks`
//!   after the block that took the request, and until then any owner may cancel it. So does a
//!   session key on terms over what a prompt may grant at once.
//! - **A passkey signs only what is bounded or delayed** ([`may_prompt`]): a session key inside
//!   the ceilings, a revocation, a change that waits, its cancelling, and a stake with no term.
//!   Everything else needs a plain key.
//!
//! A waiting change is not carried out by the clock. It holds from its height on wherever the
//! kernel asks who owns an account ([`State::owns`]), and is written into the set by the next
//! transaction the account's owner sends, or, for a waiting session key, by that key's first.

use crate::effect::Refusal;
use crate::input::{KeyGrant, TxBody};
use crate::keys::{self, Authoriser};
use crate::state::State;
use crate::types::{AccountId, Owner};

/// What waits to change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerChange {
    /// An owner to add.
    Add(Owner),
    /// An owner to remove.
    Remove(Owner),
    /// A session key on terms over what a passkey may grant at once.
    Grant(KeyGrant),
}

/// A change that has been asked for and does not hold yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    /// What changes.
    pub change: OwnerChange,
    /// The first height at which it holds.
    pub lands: u64,
}

/// An account's owners, once it has written them down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerSet {
    /// The owners, in the order they were added. At least one, at most `Params::owners_most`.
    pub owners: Vec<Owner>,
    /// The one change that may wait at a time.
    pub pending: Option<Pending>,
}

impl OwnerSet {
    /// The owners as they stand in the block at `height`: with a waiting change of owners
    /// whose height has come.
    pub fn at(&self, height: u64) -> Vec<Owner> {
        let mut owners = self.owners.clone();
        match self.pending {
            Some(Pending { change, lands }) if height >= lands => match change {
                OwnerChange::Add(owner) => {
                    if !owners.contains(&owner) {
                        owners.push(owner);
                    }
                }
                OwnerChange::Remove(owner) => owners.retain(|o| *o != owner),
                OwnerChange::Grant(_) => {}
            },
            _ => {}
        }
        owners
    }
}

/// Whether a passkey may sign this at all. Its prompt names the site and not what is signed,
/// so one tap that script in the page has turned to its own use must be able to take only
/// what is bounded (a session key inside the ceilings, which `keys::authorise` holds it to)
/// or what waits and can be cancelled. A stake with no term and a notice to unstake move
/// nothing out of the account and bind it to no term.
pub(crate) fn may_prompt(body: &TxBody) -> bool {
    matches!(
        body,
        TxBody::Authorise { .. }
            | TxBody::RevokeKey { .. }
            | TxBody::AddOwner { .. }
            | TxBody::RemoveOwner { .. }
            | TxBody::CancelOwnerChange
            | TxBody::AuthoriseLater { .. }
            | TxBody::Stake { months: 0, .. }
            | TxBody::Unstake { .. }
    )
}

impl State {
    /// An account's written owners, if it has written any. An account that has not is owned
    /// by the one it is named by.
    pub fn owner_set(&self, account: &AccountId) -> Option<&OwnerSet> {
        match &self.keys.get(account)?.authoriser {
            Authoriser::AccountKey => None,
            Authoriser::Owners(set) => Some(set),
        }
    }

    /// Whether `by` is an owner of `account` in the block at `height`. `home` is the account
    /// `by` names by itself, which the node works out: an ed25519 key's own 32 bytes, a
    /// passkey's hash. An account that has written no owners is owned by the one whose home
    /// it is.
    ///
    /// The node asks this, with the height of the block it builds, before it gives an owner's
    /// transaction a place: anyone can name any account, and the proof only says which key
    /// signed.
    pub fn owns(&self, account: &AccountId, by: &Owner, home: &AccountId, height: u64) -> bool {
        match self.owner_set(account) {
            None => home == account,
            Some(set) => set.at(height).contains(by),
        }
    }
}

/// Writes a waiting change into the account's set and its ring if its height has come.
pub(crate) fn settle(s: &mut State, account: AccountId) {
    let height = s.height;
    let Some(set) = s.owner_set(&account) else {
        return;
    };
    let Some(Pending { change, lands }) = set.pending else {
        return;
    };
    if height < lands {
        return;
    }
    let owners = set.at(height);
    if let Some(ring) = s.keys.get_mut(&account) {
        ring.authoriser = Authoriser::Owners(OwnerSet {
            owners,
            pending: None,
        });
    }
    if let OwnerChange::Grant(grant) = change {
        // A grant that no longer fits (the ring is full, its expiry has passed) is dropped.
        let _ = keys::grant(s, account, &grant);
    }
}

/// The account's written owners, or the set it begins with: the owner that signed, which is
/// the one the account is named by, or it could not have signed.
fn set_of(s: &State, account: &AccountId, by: Owner) -> OwnerSet {
    s.owner_set(account).cloned().unwrap_or(OwnerSet {
        owners: vec![by],
        pending: None,
    })
}

/// Leaves a change to wait. The account's set is written down here if it was not.
fn wait(s: &mut State, account: AccountId, mut set: OwnerSet, change: OwnerChange) {
    set.pending = Some(Pending {
        change,
        lands: s.height.saturating_add(s.params.owner_wait_blocks),
    });
    let mut ring = s.keys.get(&account).cloned().unwrap_or_default();
    ring.authoriser = Authoriser::Owners(set);
    s.keys.insert(account, ring);
}

/// Asks for an owner to be added. It is one after the wait.
pub(crate) fn add(
    s: &mut State,
    account: AccountId,
    by: Owner,
    owner: Owner,
) -> Result<(), Refusal> {
    // A project key does one job, and a second owner could do it too.
    if s.is_project_key(&account) {
        return Err(Refusal::NotAllowed);
    }
    let set = set_of(s, &account, by);
    if set.pending.is_some() {
        return Err(Refusal::OwnerPending);
    }
    if set.owners.contains(&owner) {
        return Err(Refusal::OwnerExists);
    }
    if set.owners.len() >= s.params.owners_most as usize {
        return Err(Refusal::OwnersFull);
    }
    wait(s, account, set, OwnerChange::Add(owner));
    Ok(())
}

/// Asks for an owner to be removed. It is gone after the wait. Never the last one.
pub(crate) fn remove(
    s: &mut State,
    account: AccountId,
    by: Owner,
    owner: Owner,
) -> Result<(), Refusal> {
    if s.is_project_key(&account) {
        return Err(Refusal::NotAllowed);
    }
    let set = set_of(s, &account, by);
    if !set.owners.contains(&owner) {
        return Err(Refusal::NoSuchOwner);
    }
    if set.pending.is_some() {
        return Err(Refusal::OwnerPending);
    }
    if set.owners.len() <= 1 {
        return Err(Refusal::LastOwner);
    }
    wait(s, account, set, OwnerChange::Remove(owner));
    Ok(())
}

/// Drops the waiting change, whoever asked for it.
pub(crate) fn cancel(s: &mut State, account: AccountId) -> Result<(), Refusal> {
    let waiting = s
        .owner_set(&account)
        .is_some_and(|set| set.pending.is_some());
    if !waiting {
        return Err(Refusal::NothingPending);
    }
    if let Some(Authoriser::Owners(set)) = s.keys.get_mut(&account).map(|r| &mut r.authoriser) {
        set.pending = None;
    }
    Ok(())
}

/// Asks for a session key on any terms a key may have. It is authorised after the wait, with
/// an expiry counted from then.
pub(crate) fn later(
    s: &mut State,
    account: AccountId,
    by: Owner,
    grant: &KeyGrant,
) -> Result<(), Refusal> {
    if s.is_project_key(&account) {
        return Err(Refusal::NotAllowed);
    }
    let set = set_of(s, &account, by);
    if set.pending.is_some() {
        return Err(Refusal::OwnerPending);
    }
    let lands = s.height.saturating_add(s.params.owner_wait_blocks);
    keys::well_formed(&account, grant, lands, s.params.key_life_blocks)?;
    wait(s, account, set, OwnerChange::Grant(*grant));
    Ok(())
}
