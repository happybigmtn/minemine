//! Session keys (GDD 11, "Keys: who signs, and how an account is kept"; `docs/build/KEYS.md`).
//!
//! An account keeps a small ring of keys that may sign for it inside a scope, a daily limit, a
//! daily tip allowance and an expiry. Only the account's authoriser adds or removes one. A
//! session key has its own nonce and its own allowance, so nothing it sends can delay or displace
//! what the authoriser sends, a revocation least of all.
//!
//! These are not the delegations of `tables.rs` (`TxBody::Delegate`, invariant 9), which set a
//! budget aside in escrow for a key that buys in as itself. A session key holds nothing: it signs
//! for the account, and the account's own balances move.

use crate::effect::Refusal;
use crate::input::{Authority, KeyGrant, Signed, TxBody};
use crate::num::{checked_mul_div, Amount};
use crate::state::State;
use crate::types::{AccountId, Asset};

/// Scope: enter and leave a public lobby, and act and open at a table.
pub const PLAY: u8 = 1;
/// Scope: claim a mining minute and answer the hour's lot.
pub const MINE: u8 = 2;
/// Scope: the market's swaps, and a waiting swap that does not stake.
pub const TRADE: u8 = 4;
/// Scope: a transfer of MINE inside the day's tip allowance.
pub const TIP: u8 = 8;
/// Every scope there is. A grant that names any other bit is refused.
pub const EVERY_SCOPE: u8 = PLAY | MINE | TRADE | TIP;

/// Who may add or remove an account's session keys.
///
/// Today there is one kind. The type exists so that a second kind (a sign-in credential the
/// kernel is handed already verified, or a key derived by the validators' threshold) is a new
/// variant here and in [`Authority`], and changes nothing about the session keys themselves
/// (`docs/build/KEYS.md`, "Where another authoriser plugs in").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Authoriser {
    /// The account's own key: the 32 bytes the account is named by.
    #[default]
    AccountKey,
}

/// One session key of an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionKey {
    /// The key.
    pub key: AccountId,
    /// What it may sign, as bits: [`PLAY`], [`MINE`], [`TRADE`], [`TIP`].
    pub scope: u8,
    /// The most it may spend in a day: buy-ins and what it sells into the market, counted gross.
    pub limit: Amount,
    /// The most it may send in tips in a day.
    pub tips: Amount,
    /// The last height at which it may sign.
    pub expires: u64,
    /// The number its next counted transaction must carry.
    pub nonce: u64,
    /// The day `spent` and `tipped` count in: the height over `Params::key_day_blocks`.
    pub day: u64,
    /// What it has spent in that day.
    pub spent: Amount,
    /// What it has tipped in that day.
    pub tipped: Amount,
    /// The epoch `general` counts in.
    pub general_epoch: u64,
    /// General-lane transactions it has sent in that epoch.
    pub general: u32,
}

/// An account's session keys.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct KeyRing {
    /// Who may add or remove keys.
    pub authoriser: Authoriser,
    /// The highest nonce a removed key had reached. A key added later begins there, so no
    /// transaction a removed key signed can be accepted again if the same key is added back.
    pub floor: u64,
    /// The keys, in the order they were added. At most `Params::keys_most`.
    pub keys: Vec<SessionKey>,
}

impl KeyRing {
    /// The session key `key`, if the ring holds it.
    pub fn get(&self, key: &AccountId) -> Option<&SessionKey> {
        self.keys.iter().find(|k| k.key == *key)
    }
}

/// What kind of cost a session key's transaction has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Counted {
    /// Nothing.
    Free,
    /// Against the day's limit.
    Spend,
    /// Against the day's tip allowance.
    Tip,
}

/// What a transaction of a session key would cost it, were it carried out.
///
/// The amount sits beside the kind and is not a payload of it: an enum that carries a 128-bit
/// number crashes the Kani compiler (`chain/proofs/README.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cost {
    /// What it counts against.
    pub kind: Counted,
    /// How much. Zero when free.
    pub amount: Amount,
}

impl Cost {
    const FREE: Cost = Cost {
        kind: Counted::Free,
        amount: 0,
    };

    fn spend(amount: Amount) -> Cost {
        Cost {
            kind: Counted::Spend,
            amount,
        }
    }

    fn tip(amount: Amount) -> Cost {
        Cost {
            kind: Counted::Tip,
            amount,
        }
    }
}

/// What Embers are worth in MINE at the pool's price as the last block left it, rounded up. With
/// no pool there is no price, and the sale counts as more than any limit.
fn embers_in_mine(s: &State, embers: Amount) -> Amount {
    if s.pool.embers == 0 {
        return Amount::MAX;
    }
    match checked_mul_div(embers, s.pool.mine, s.pool.embers) {
        Some(floor) => floor.saturating_add(1),
        None => Amount::MAX,
    }
}

/// The scope a session key needs for a transaction and what the transaction would cost it, or
/// the refusal if no session key may send it at all.
pub(crate) fn price(s: &State, body: &TxBody) -> Result<(u8, Cost), Refusal> {
    Ok(match body {
        // A private room is seated by its host, not by the chain: a buy-in there could be lost
        // on purpose to seats of the thief's choosing. The account's own key buys in to a room.
        TxBody::Enter { lobby } if lobby.room != 0 => return Err(Refusal::OutOfScope),
        // A tier that does not exist costs nothing here and is refused by its own rule.
        TxBody::Enter { lobby } => (PLAY, Cost::spend(s.buy_in(lobby.tier).unwrap_or(0))),
        TxBody::Leave { .. } => (PLAY, Cost::FREE),
        TxBody::Swap { sell, amount, .. } => (TRADE, Cost::spend(sold(s, *sell, *amount))),
        // A waiting swap that stakes what it buys would lock the account's MINE for a term.
        TxBody::SetWaiting {
            then_stake: true, ..
        } => return Err(Refusal::OutOfScope),
        TxBody::SetWaiting { sell, amount, .. } => (TRADE, Cost::spend(sold(s, *sell, *amount))),
        TxBody::CancelWaiting => (TRADE, Cost::FREE),
        TxBody::Transfer {
            asset: Asset::Mine,
            amount,
            ..
        } => (TIP, Cost::tip(*amount)),
        TxBody::Authorise { .. } | TxBody::RevokeKey { .. } => return Err(Refusal::NotOwner),
        // Embers sent, an invite, a grant, a delegation, a stake in any form and the standing
        // instructions are the account's own key's.
        TxBody::Transfer { .. }
        | TxBody::Invite { .. }
        | TxBody::FaucetGrant { .. }
        | TxBody::Delegate { .. }
        | TxBody::Revoke { .. }
        | TxBody::Stake { .. }
        | TxBody::Unstake { .. }
        | TxBody::ChooseTerm { .. }
        | TxBody::ExtendLock { .. }
        | TxBody::Instruct(_) => return Err(Refusal::OutOfScope),
    })
}

/// What a sale into the market counts for against the day's limit: MINE at its amount, Embers
/// at the pool's price.
fn sold(s: &State, sell: Asset, amount: Amount) -> Amount {
    match sell {
        Asset::Mine => amount,
        Asset::Ember => embers_in_mine(s, amount),
    }
}

/// Whether what a transaction presents is the account's authoriser speaking.
///
/// This is the one place the kernel decides who may change an account's keys. A second kind of
/// authoriser adds an arm here: it would compare the claims of a credential the node has
/// verified with what the ring records for the account.
fn authorised(authoriser: Authoriser, signed: Signed, by: Authority) -> Result<(), Refusal> {
    match (authoriser, by) {
        (Authoriser::AccountKey, Authority::AccountKey) => match signed {
            Signed::Account => Ok(()),
            Signed::Session(_) => Err(Refusal::NotOwner),
        },
    }
}

impl State {
    /// The account's authoriser: the ring's, or the account's own key if it has no ring yet.
    fn authoriser_of(&self, account: &AccountId) -> Authoriser {
        self.keys
            .get(account)
            .map_or(Authoriser::default(), |ring| ring.authoriser)
    }

    /// The day a session key's limits count in at the state's height.
    pub fn key_day(&self) -> u64 {
        self.height / self.params.key_day_blocks.max(1)
    }

    /// Whether `key` may sign for `account` within `scope` in the block at `height`, for what
    /// moves no money and so is not a kernel transaction: play at a table, a mining claim, an
    /// answer. The node asks this, with the height of the block it is executing, before it
    /// carries such a call out.
    pub fn key_may(
        &self,
        account: &AccountId,
        key: &AccountId,
        scope: u8,
        height: u64,
    ) -> Result<(), Refusal> {
        let live = self
            .keys
            .get(account)
            .and_then(|ring| ring.get(key))
            .ok_or(Refusal::NoSuchKey)?;
        if height > live.expires {
            return Err(Refusal::KeyExpired);
        }
        if live.scope & scope != scope {
            return Err(Refusal::OutOfScope);
        }
        Ok(())
    }
}

/// Adds a session key to an account, or replaces the terms of one it has.
pub(crate) fn authorise(
    s: &mut State,
    account: AccountId,
    signed: Signed,
    by: Authority,
    grant: &KeyGrant,
) -> Result<(), Refusal> {
    authorised(s.authoriser_of(&account), signed, by)?;
    // A project key does one job, and a key that signed for one could do it too.
    if s.is_project_key(&account) {
        return Err(Refusal::NotAllowed);
    }
    let height = s.height;
    let last = height.saturating_add(s.params.key_life_blocks);
    if grant.key == account
        || grant.scope == 0
        || grant.scope & !EVERY_SCOPE != 0
        || grant.expires <= height
        || grant.expires > last
    {
        return Err(Refusal::BadKey);
    }
    let most = s.params.keys_most as usize;
    let mut ring = s.keys.get(&account).cloned().unwrap_or_default();
    // Keys that have expired make room. Their nonces raise the floor as a revocation would.
    let mut floor = ring.floor;
    ring.keys.retain(|k| {
        let keep = k.key == grant.key || height <= k.expires;
        if !keep {
            floor = floor.max(k.nonce);
        }
        keep
    });
    ring.floor = floor;
    if let Some(live) = ring.keys.iter_mut().find(|k| k.key == grant.key) {
        // The same key again: new terms. Its nonce and what it has spent today stand.
        live.scope = grant.scope;
        live.limit = grant.limit;
        live.tips = grant.tips;
        live.expires = grant.expires;
    } else {
        if ring.keys.len() >= most {
            return Err(Refusal::KeysFull);
        }
        ring.keys.push(SessionKey {
            key: grant.key,
            scope: grant.scope,
            limit: grant.limit,
            tips: grant.tips,
            expires: grant.expires,
            nonce: ring.floor,
            day: s.key_day(),
            spent: 0,
            tipped: 0,
            general_epoch: s.epoch,
            general: 0,
        });
    }
    s.keys.insert(account, ring);
    Ok(())
}

/// Removes a session key from an account. It signs nothing from this item on.
pub(crate) fn revoke(
    s: &mut State,
    account: AccountId,
    signed: Signed,
    by: Authority,
    key: AccountId,
) -> Result<(), Refusal> {
    authorised(s.authoriser_of(&account), signed, by)?;
    let ring = s.keys.get_mut(&account).ok_or(Refusal::NoSuchKey)?;
    let at = ring
        .keys
        .iter()
        .position(|k| k.key == key)
        .ok_or(Refusal::NoSuchKey)?;
    let gone = ring.keys.remove(at);
    ring.floor = ring.floor.max(gone.nonce);
    Ok(())
}
