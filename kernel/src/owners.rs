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
//! - **Owners have an order of strength** ([`OwnerSet::rank`]): a plain key before a passkey,
//!   and an older owner before a newer of its kind. A stronger owner's change takes the place
//!   of a weaker's that waits; a weaker owner cannot cancel a stronger's removal, and no owner
//!   cancels its own removal. So the strongest owner can always end as the only one.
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
    /// The owner that asked for it. Who may cancel it or put another in its place is decided
    /// against this owner's strength ([`OwnerSet::rank`]).
    pub by: Owner,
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
    /// An owner's strength, lower being stronger: a plain key before a passkey, and among
    /// owners of one kind the one written down earlier. So an account has exactly one
    /// strongest owner. A plain key is stronger because it is what the player was told is the
    /// account ("whoever has the words owns the account") and because it could send the
    /// account's MINE away at once anyway; an older owner is stronger than a newer of its kind
    /// because an owner a thief gets added is always the newest.
    pub fn rank(&self, owner: &Owner) -> (u8, usize) {
        let kind = match owner {
            Owner::Key(_) => 0,
            Owner::Passkey(_) => 1,
        };
        match self.owners.iter().position(|o| o == owner) {
            Some(at) => (kind, at),
            // An owner whose adding waits, or has come to hold and is not written down yet,
            // is the newest of its kind.
            None if matches!(self.pending, Some(p) if p.change == OwnerChange::Add(*owner)) => {
                (kind, self.owners.len())
            }
            None => (2, usize::MAX),
        }
    }

    /// Whether `by` may put a change of its own where one already waits: only if it is
    /// strictly stronger than the owner that asked for the waiting one. A weaker owner
    /// therefore cannot keep the one place taken against a stronger, and asking again never
    /// moves a stronger owner's change.
    fn may_replace(&self, by: &Owner) -> bool {
        self.pending
            .is_none_or(|waiting| self.rank(by) < self.rank(&waiting.by))
    }

    /// Whether `by` may cancel the waiting change. Never the owner it removes, unless that
    /// owner asked for its own removal. Never a passkey a plain key's. A removal, only an owner at least as strong as the one that asked, so
    /// that the strongest owner's removals cannot be stopped by the others; an added owner or
    /// a waiting grant, any owner of the asker's kind or stronger, so that any device can stop
    /// what a tricked tap asked for.
    fn may_cancel(&self, by: &Owner) -> bool {
        let Some(waiting) = self.pending else {
            return false;
        };
        let (mine, theirs) = (self.rank(by), self.rank(&waiting.by));
        match waiting.change {
            OwnerChange::Remove(target) => (target != *by || waiting.by == *by) && mine <= theirs,
            OwnerChange::Add(_) | OwnerChange::Grant(_) => mine.0 <= theirs.0,
        }
    }

    /// The strongest owner in the block at `height`.
    pub fn strongest(&self, height: u64) -> Option<Owner> {
        let now = self.at(height);
        now.iter().copied().min_by_key(|o| self.rank(o))
    }

    /// The owners as they stand in the block at `height`: with a waiting change of owners
    /// whose height has come.
    pub fn at(&self, height: u64) -> Vec<Owner> {
        let mut owners = self.owners.clone();
        match self.pending {
            Some(Pending { change, lands, .. }) if height >= lands => match change {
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
/// or what waits and can be cancelled. A notice to unstake moves nothing out of the account.
/// A stake that names no term binds the account to none only while its stake has none: MINE
/// added to a stake joins that stake's term and its lock, so once the account's stake has a
/// chosen term or a running lock a passkey may add nothing to it, or one tap could lock the
/// whole balance for as long as that stake is locked.
pub(crate) fn may_prompt(s: &State, account: &AccountId, body: &TxBody) -> bool {
    match body {
        TxBody::Authorise { .. }
        | TxBody::RevokeKey { .. }
        | TxBody::AddOwner { .. }
        | TxBody::RemoveOwner { .. }
        | TxBody::CancelOwnerChange
        | TxBody::AuthoriseLater { .. }
        | TxBody::Unstake { .. } => true,
        TxBody::Stake { months: 0, .. } => s
            .stakes
            .get(account)
            .is_none_or(|stake| stake.months == 0 && stake.lock_end_day == 0),
        _ => false,
    }
}

impl State {
    /// Whether a transaction of `by` for `account` would be paid for from the strongest owner's
    /// spare allowance, were the account's own spent ([`spare`]). The node asks, so that it
    /// puts in a block nothing the kernel would refuse for a spent allowance.
    pub fn has_spare(&self, account: &AccountId, by: &Owner, body: &TxBody) -> bool {
        spare(self, account, by, body)
    }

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
        if self.custody.contains_key(account) {
            return false;
        }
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
    let Some(Pending { change, lands, .. }) = set.pending else {
        return;
    };
    if height < lands {
        return;
    }
    let owners = set.at(height);
    if let Some(Authoriser::Owners(set)) = s.keys.get_mut(&account).map(|r| &mut r.authoriser) {
        set.owners = owners;
        set.pending = None;
    }
    if let OwnerChange::Grant(grant) = change {
        // A grant that no longer fits (the ring is full, its expiry has passed) is dropped,
        // and `State::key_may` never honoured it.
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

/// Leaves a change to wait, in the place of whatever weaker owner's change waited. The
/// account's set is written down here if it was not.
fn wait(s: &mut State, account: AccountId, mut set: OwnerSet, by: Owner, change: OwnerChange) {
    set.pending = Some(Pending {
        change,
        lands: s.height.saturating_add(s.params.owner_wait_blocks),
        by,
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
    if !set.may_replace(&by) {
        return Err(Refusal::OwnerPending);
    }
    if set.owners.contains(&owner) {
        return Err(Refusal::OwnerExists);
    }
    if set.owners.len() >= s.params.owners_most as usize {
        return Err(Refusal::OwnersFull);
    }
    wait(s, account, set, by, OwnerChange::Add(owner));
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
    if !set.may_replace(&by) {
        return Err(Refusal::OwnerPending);
    }
    if set.owners.len() <= 1 {
        return Err(Refusal::LastOwner);
    }
    wait(s, account, set, by, OwnerChange::Remove(owner));
    Ok(())
}

/// Drops the waiting change, if `by` may ([`OwnerSet::may_cancel`]).
pub(crate) fn cancel(s: &mut State, account: AccountId, by: Owner) -> Result<(), Refusal> {
    let Some(set) = s.owner_set(&account).filter(|set| set.pending.is_some()) else {
        return Err(Refusal::NothingPending);
    };
    if !set.may_cancel(&by) {
        return Err(Refusal::Outranked);
    }
    if let Some(Authoriser::Owners(set)) = s.keys.get_mut(&account).map(|r| &mut r.authoriser) {
        set.pending = None;
    }
    Ok(())
}

/// Whether a transaction may be paid for from the strongest owner's spare allowance once the
/// account's allowance of general transactions is spent: the removal of an owner, a cancelling
/// or the revocation of a session key, sent by the account's strongest owner (the one it is
/// named by, while it has written no others), while fewer than `owner_spare_allowance` have
/// been this epoch.
///
/// The account's allowance is one count for its owners and all its session keys. Without this
/// a weaker owner, or a stolen session key, could spend it each hour, and then neither it nor
/// any key could be removed or revoked. It is a small count of its own (kept in the ring, so an
/// account with neither a session key nor a second owner has none and needs none) and not an
/// exemption: a transaction that changes nothing costs one of it like any other, and past it
/// the strongest owner is refused as anyone is.
pub(crate) fn spare(s: &State, account: &AccountId, by: &Owner, body: &TxBody) -> bool {
    if !matches!(
        body,
        TxBody::RemoveOwner { .. } | TxBody::CancelOwnerChange | TxBody::RevokeKey { .. }
    ) {
        return false;
    }
    let Some(ring) = s.keys.get(account) else {
        return false;
    };
    let used = if ring.spare_epoch == s.epoch {
        ring.spare
    } else {
        0
    };
    // Whoever signs here is an owner (`transact` asked): the only one, or one of those written.
    let strongest = s
        .owner_set(account)
        .is_none_or(|set| set.strongest(s.height) == Some(*by));
    strongest && used < s.params.owner_spare_allowance
}

/// Counts one transaction against the strongest owner's spare allowance.
pub(crate) fn spend_spare(s: &mut State, account: AccountId) {
    let epoch = s.epoch;
    if let Some(ring) = s.keys.get_mut(&account) {
        if ring.spare_epoch != epoch {
            ring.spare_epoch = epoch;
            ring.spare = 0;
        }
        ring.spare += 1;
    }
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
    if !set.may_replace(&by) {
        return Err(Refusal::OwnerPending);
    }
    let lands = s.height.saturating_add(s.params.owner_wait_blocks);
    keys::well_formed(&account, grant, lands, s.params.key_life_blocks)?;
    wait(s, account, set, by, OwnerChange::Grant(*grant));
    Ok(())
}
