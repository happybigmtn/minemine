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
use crate::owners::{OwnerChange, OwnerSet, Pending};
use crate::state::State;
use crate::types::{AccountId, Asset, Owner};

/// Scope: enter and leave a public lobby, and act and open at a table.
pub const PLAY: u8 = 1;
/// Scope: claim a mining minute and answer the hour's lot.
pub const MINE: u8 = 2;
/// Scope: the market's swaps, and a waiting swap that does not stake.
pub const TRADE: u8 = 4;
/// Scope: a transfer of MINE inside the day's tip allowance.
pub const TIP: u8 = 8;
/// Scope: curated ART primary mints and secondary P2P buys, bounded by the key's daily limit
/// (`ART-VERTICAL.md` §4.2). Bit 16 stays reserved for MYTH (`M04`).
pub const ART: u8 = 32;
/// Every scope there is. A grant that names any other bit is refused.
pub const EVERY_SCOPE: u8 = PLAY | MINE | TRADE | TIP | ART;

/// Who may add or remove an account's session keys: its owners.
///
/// The type exists so that another kind (a sign-in credential the kernel is handed already
/// verified) is a new variant here and in [`Authority`], and changes nothing about the session
/// keys themselves (`docs/build/KEYS.md`, "Where another authoriser plugs in").
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Authoriser {
    /// The one owner the account is named by: the ed25519 key its 32 bytes are, or the passkey
    /// whose public key hashes to them. An account has this until it writes its owners down.
    #[default]
    AccountKey,
    /// The owners the account has written down, with the change that waits (`owners.rs`).
    Owners(OwnerSet),
}

/// Whether a session key with expiry `expires` has expired at block `height`.
/// `expires == 0` means permanent — never expires until explicitly revoked via `RevokeKey`.
#[must_use]
pub fn is_expired(height: u64, expires: u64) -> bool {
    expires != 0 && height > expires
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
    /// The last height at which it may sign, or `0` for a permanent key (until explicitly revoked).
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
    /// Whether a passkey granted it at once, by a prompt. What such keys take is also counted
    /// together, for the whole account ([`Prompted`]).
    pub prompted: bool,
}

/// What every session key a passkey granted at once has spent and tipped in one day, together,
/// for one account. The ceilings on what a prompt may grant bound one grant; without this a
/// passkey could grant a key, let it spend, revoke it and grant another, each new key beginning
/// at nothing. This count is the account's, so it stands across a revocation, new terms, a key
/// that expires and a key that takes its place, and it is held to the same ceilings: what one
/// passkey can hand out by any number of taps in a day is what one tap can.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Prompted {
    /// The day the two count in: the height over `Params::key_day_blocks`.
    pub day: u64,
    /// Spent in that day by keys a passkey granted at once.
    pub spent: Amount,
    /// Tipped in that day by such keys.
    pub tipped: Amount,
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
    /// What the keys a passkey granted at once have taken today, together.
    pub prompted: Prompted,
    /// The epoch `spare` counts in.
    pub spare_epoch: u64,
    /// Removals of an owner, cancellings and revocations of a session key the strongest owner
    /// has sent in that epoch after the account's allowance of general transactions was spent
    /// (`Params::owner_spare_allowance`; `owners::spare`).
    pub spare: u32,
}

impl KeyRing {
    /// The session key `key`, if the ring holds it.
    pub fn get(&self, key: &AccountId) -> Option<&SessionKey> {
        self.keys.iter().find(|k| k.key == *key)
    }

    /// Whether `key` is in the ring or could be put in it in the block at `height`: keys past
    /// their expiry make room, as they do when a key is authorised.
    pub fn has_room(&self, key: &AccountId, height: u64, most: usize) -> bool {
        self.get(key).is_some()
            || self
                .keys
                .iter()
                .filter(|k| !is_expired(height, k.expires))
                .count()
                < most
    }

    /// The grant that waited and holds in the block at `height`, if one does and it has not
    /// been written into the ring yet.
    pub fn due_grant(&self, height: u64) -> Option<&KeyGrant> {
        match &self.authoriser {
            Authoriser::Owners(OwnerSet {
                pending:
                    Some(Pending {
                        change: OwnerChange::Grant(grant),
                        lands,
                        ..
                    }),
                ..
            }) if height >= *lands => Some(grant),
            _ => None,
        }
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

    pub(crate) fn spend(amount: Amount) -> Cost {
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
        // A house book counts against the key's day what it takes from the account now: its
        // stake and the jackpot feed paid on top of it (CASINO-GRILL, the feed and session
        // keys). The feed is the one the book states; the book is refused unless it is the
        // pool's exact fraction (`jackpot::check_feed`). Each later raise (a double, an ODDS)
        // counts when it is made, against the day and terms of the key that sends it
        // (`apply::raise`; the chain digest's finding 1). A sum past every amount is past every
        // limit.
        TxBody::HouseBet { stake, feed, .. } => (PLAY, Cost::spend(stake.saturating_add(*feed))),
        // A claim only brings the account's own accrued MINE into its balance.
        TxBody::HouseClaim => (PLAY, Cost::FREE),
        // A gift to the Hearth is MINE given away, as a tip is; a take only brings in what the
        // account's own day allows.
        TxBody::HearthGive { amount } => (TIP, Cost::tip(*amount)),
        TxBody::HearthTake => (PLAY, Cost::FREE),
        // Leaving light is a gift, as giving to the Hearth is.
        TxBody::HearthLeave { amount } => (TIP, Cost::tip(*amount)),
        TxBody::Swap { sell, amount, .. } => (TRADE, Cost::spend(sold(s, *sell, *amount))),
        // A waiting swap that stakes what it buys would lock the account's MINE for a term.
        TxBody::SetWaiting {
            then_stake: true, ..
        } => return Err(Refusal::OutOfScope),
        TxBody::SetWaiting { sell, amount, .. } => (TRADE, Cost::spend(sold(s, *sell, *amount))),
        TxBody::CancelWaiting => (TRADE, Cost::FREE),
        // The forward (GDD 9.5). Opening a position counts the MINE offered. Closing one takes
        // nothing out of the account, but a close at a bad price gives the account's MINE to
        // whoever is on the other side of it, so it counts what the shares are worth
        // (`State::forward_worth`). Taking what the forward owes is free.
        TxBody::FwdOpen { mine, .. } => (TRADE, Cost::spend(*mine)),
        TxBody::FwdClose { side, shares, .. } => {
            (TRADE, Cost::spend(s.forward_worth(*side, *shares)))
        }
        TxBody::FwdClaim | TxBody::FwdPayOut { .. } => (TRADE, Cost::FREE),
        TxBody::FwdHouseOpen { margin, .. } => (TRADE, Cost::spend(*margin)),
        TxBody::HouseFund { amount } => (PLAY, Cost::spend(*amount)),
        TxBody::FwdFund { amount } => (TRADE, Cost::spend(*amount)),
        // A business pool's claim or collect only brings the account's own accrued MINE into
        // its balance, as a house claim does; a fund pays the account's MINE into the pool.
        TxBody::PoolClaim { .. } | TxBody::PoolCollect { .. } | TxBody::PoolPayPayable { .. } => {
            (PLAY, Cost::FREE)
        }
        TxBody::PoolFund { amount, .. } => (TRADE, Cost::spend(*amount)),
        // Curated ART purchases (`ArtMint`, `ArtBuy`) count their maximum debit against the
        // session key's daily spend limit under scope `ART = 32`. Ownership-moving and
        // destructive ART actions (`ArtBurn`, `ArtTransfer`, `ArtList`, `ArtUnlist`) stay
        // owner-only.
        TxBody::MemeSwap { side, amount, .. }
        | TxBody::MemeTickerSwap { side, amount, .. } => (
            TRADE,
            match side {
                crate::Side::Buy => Cost::spend(*amount),
                crate::Side::Sell => Cost::FREE,
            },
        ),
        TxBody::MemeOpenAuction {
            opening_bid_wei, ..
        } => (TRADE, Cost::spend(*opening_bid_wei)),
        TxBody::MemeBid { bid_wei, .. } => (TRADE, Cost::spend(*bid_wei)),
        TxBody::MemeFinalizeAuction { .. } => (TRADE, Cost::FREE),
        TxBody::ArtMint { max_cost, .. } => (ART, Cost::spend(*max_cost)),
        TxBody::ArtBuy { max_price, .. } => (ART, Cost::spend(*max_price)),
        TxBody::ArtReveal { .. } => (ART, Cost::FREE),
        TxBody::ArtBurn { .. }
        | TxBody::ArtTransfer { .. }
        | TxBody::ArtList { .. }
        | TxBody::ArtListCurvePlus { .. }
        | TxBody::ArtUnlist { .. } => return Err(Refusal::OutOfScope),
        TxBody::SpotAddLiquidity {
            asset,
            mine_amount,
            token_amount,
            ..
        } => {
            let tok_val = crate::spot::tokens_in_mine(s, *asset, *token_amount);
            (TRADE, Cost::spend(mine_amount.saturating_add(tok_val)))
        }
        TxBody::SpotRemoveLiquidity { .. }
        | TxBody::SpotCancelLimit { .. }
        | TxBody::SpotClaimLpRewards { .. } => (TRADE, Cost::FREE),
        TxBody::SpotSwap {
            asset,
            side,
            amount,
            ..
        }
        | TxBody::SpotSetLimit {
            asset,
            side,
            amount,
            ..
        }
        | TxBody::SpotLadderTrade {
            asset,
            side,
            amount,
            ..
        }
        | TxBody::SpotTakeQuote {
            asset,
            side,
            amount,
            ..
        } => {
            let spend = match side {
                crate::types::SpotSide::SellMine => *amount,
                crate::types::SpotSide::SellToken => {
                    crate::spot::tokens_in_mine(s, *asset, *amount)
                }
            };
            (TRADE, Cost::spend(spend))
        }
        TxBody::VaultFund { amount } => (TRADE, Cost::spend(*amount)),
        TxBody::SpotSetQuote {
            asset,
            bid_mine,
            ask_tokens,
            ..
        } => {
            let tok_val = if *ask_tokens > 0 {
                crate::spot::tokens_in_mine(s, *asset, *ask_tokens)
            } else {
                0
            };
            (TRADE, Cost::spend(bid_mine.saturating_add(tok_val)))
        }
        TxBody::SpotCancelQuote { .. }
        | TxBody::OddsCancelOrder { .. }
        | TxBody::OddsClaim { .. } => (TRADE, Cost::FREE),
        TxBody::OddsPlaceOrder {
            side,
            price_bps,
            shares,
            ..
        } => (
            TRADE,
            match side {
                crate::odds_book::OddsSide::Buy => Cost::spend(
                    crate::odds_book::buy_cost(*shares, *price_bps).unwrap_or(Amount::MAX),
                ),
                crate::odds_book::OddsSide::Sell => Cost::spend(*shares),
            },
        ),
        // A PERP position verb (PERP-PRODUCT §4.2): an open or increase commits the account's
        // MINE as margin and counts it; a close or reduce can give the escrowed MINE to the
        // pool on a loss, so it counts what the obligation still locks — the same convention
        // `FwdClose` uses for the shares' worth.
        TxBody::Perp { call } => (
            TRADE,
            Cost::spend(match call {
                crate::perp::PerpUserCall::Open { margin, .. } => *margin,
                crate::perp::PerpUserCall::Increase { add_margin, .. } => *add_margin,
                crate::perp::PerpUserCall::Reduce {
                    obligation,
                    keep_margin,
                    ..
                } => obligation_locked(s, *obligation).saturating_sub(*keep_margin),
                crate::perp::PerpUserCall::Close { obligation, .. } => {
                    obligation_locked(s, *obligation)
                }
            }),
        ),
        TxBody::Transfer {
            asset: Asset::Mine,
            amount,
            ..
        } => (TIP, Cost::tip(*amount)),
        TxBody::TransferAsset {
            asset: crate::types::AssetId::MINE,
            amount,
            ..
        } => (TIP, Cost::tip(*amount)),
        TxBody::Custody(_)
        | TxBody::Authorise { .. }
        | TxBody::RevokeKey { .. }
        | TxBody::AddOwner { .. }
        | TxBody::RemoveOwner { .. }
        | TxBody::CancelOwnerChange
        | TxBody::AuthoriseLater { .. } => return Err(Refusal::NotOwner),
        // Embers sent, external assets, bridge burns, loss claims, keeper sweeps, an invite,
        // a grant, a delegation, a stake in any form and the standing instructions are the
        // account's own key's.
        TxBody::Transfer { .. }
        | TxBody::TransferAsset { .. }
        | TxBody::BridgeBurn { .. }
        | TxBody::ClaimLossAirdrop { .. }
        | TxBody::ClaimSeason1Points { .. }
        | TxBody::SweepExpired { .. }
        | TxBody::TransferToken { .. }
        | TxBody::Invite { .. }
        | TxBody::FaucetGrant { .. }
        | TxBody::Delegate { .. }
        | TxBody::Revoke { .. }
        | TxBody::Stake { .. }
        | TxBody::Unstake { .. }
        | TxBody::ChooseTerm { .. }
        | TxBody::ExtendLock { .. }
        | TxBody::VeLock { .. }
        | TxBody::VeExtend { .. }
        | TxBody::VeSetAutoExtend { .. }
        | TxBody::VeWithdraw { .. }
        | TxBody::VeClaim { .. }
        | TxBody::GradCommitAsk { .. }
        | TxBody::GradRevealAsk { .. }
        | TxBody::Instruct(_) => return Err(Refusal::OutOfScope),
    })
}

/// The MINE a PERP obligation still locks, for the key-budget price of a close or reduce:
/// the obligation's own `locked` on the PERP pool, or zero when no PERP position carries
/// `obligation`. Never matches an obligation number belonging to another business pool.
fn obligation_locked(s: &State, obligation: u64) -> Amount {
    let Some(business) = s.perp_markets.values().next().map(|m| m.business) else {
        return 0;
    };
    if !s.perp_positions.contains_key(&(business, obligation)) {
        return 0;
    }
    s.biz_obligations
        .get(&(business, obligation))
        .map(|ob| ob.locked)
        .unwrap_or(0)
}

/// What a sale into the market counts for against the day's limit: MINE at its amount, Embers
/// at the pool's price.
fn sold(s: &State, sell: Asset, amount: Amount) -> Amount {
    match sell {
        Asset::Mine => amount,
        Asset::Ember => embers_in_mine(s, amount),
    }
}

/// Whether what a transaction presents is the account's authoriser speaking, and which owner
/// it is.
///
/// Whether the signer is an owner at all was decided before the transaction's nonce was spent
/// (`apply.rs`, `transact`, by [`State::owns`]). What is left to say here is that a session key
/// is never one. A second kind of authority adds an arm: it would compare the claims of a
/// credential the node has verified with what the ring records for the account.
fn authorised(account: &AccountId, signed: Signed, by: Authority) -> Result<Owner, Refusal> {
    match (signed, by) {
        (Signed::Account, Authority::AccountKey) => Ok(Owner::Key(account.0)),
        (Signed::Owner(owner), Authority::AccountKey) => Ok(owner),
        (Signed::Session(_), Authority::AccountKey) => Err(Refusal::NotOwner),
    }
}

/// Whether a grant could be a session key's terms for `account` if authorised at `height`.
pub(crate) fn well_formed(
    account: &AccountId,
    grant: &KeyGrant,
    height: u64,
    life: u64,
) -> Result<(), Refusal> {
    let bad_expiry = grant.expires != 0
        && (grant.expires <= height || grant.expires > height.saturating_add(life));
    if grant.key == *account
        || grant.scope == 0
        || grant.scope & !EVERY_SCOPE != 0
        || bad_expiry
    {
        return Err(Refusal::BadKey);
    }
    Ok(())
}

impl State {
    /// The most a passkey may grant a session key at once, as the ladder stands: its daily
    /// limit and its daily tip allowance. Also the most every key a passkey granted may take
    /// from the account in a day, together ([`Prompted`]).
    pub fn prompt_ceilings(&self) -> (Amount, Amount) {
        let p = &self.params;
        let lowest = self.buy_in(0).unwrap_or(0);
        (
            lowest.saturating_mul(Amount::from(p.prompt_limit_buy_ins)),
            lowest.saturating_mul(Amount::from(p.prompt_tips_buy_ins)),
        )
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
        let ring = self.keys.get(account).ok_or(Refusal::NoSuchKey)?;
        // A grant that waited and whose height has come holds from that height, though it is
        // written into the ring only by the key's first transaction (`owners::settle`).
        // But only if it would be: a grant that finds the ring full when it comes due is
        // dropped, and must not sign in the meantime.
        let most = self.params.keys_most as usize;
        let (expires, has) = match (ring.due_grant(height), ring.get(key)) {
            (Some(grant), _) if grant.key == *key && ring.has_room(key, height, most) => {
                (grant.expires, grant.scope)
            }
            (_, Some(live)) => (live.expires, live.scope),
            _ => return Err(Refusal::NoSuchKey),
        };
        if is_expired(height, expires) {
            return Err(Refusal::KeyExpired);
        }
        if has & scope != scope {
            return Err(Refusal::OutOfScope);
        }
        Ok(())
    }
}

/// Adds a session key to an account, or replaces the terms of one it has, at once.
///
/// A plain key may give any terms: it could send the account's MINE away itself. A passkey
/// signs by a prompt that does not show what is signed, so what one tap may hand out at once
/// has ceilings: a daily limit and a tip allowance in lowest buy-ins, and an expiry. Terms over
/// a ceiling take the delayed path (`TxBody::AuthoriseLater`).
pub(crate) fn authorise(
    s: &mut State,
    account: AccountId,
    signed: Signed,
    by: Authority,
    grant: &KeyGrant,
) -> Result<(), Refusal> {
    let owner = authorised(&account, signed, by)?;
    // A project key does one job, and a key that signed for one could do it too.
    if s.is_project_key(&account) {
        return Err(Refusal::NotAllowed);
    }
    well_formed(&account, grant, s.height, s.params.key_life_blocks)?;
    let prompted = matches!(owner, Owner::Passkey(_));
    if prompted {
        let (limit, tips) = s.prompt_ceilings();
        if grant.limit > limit
            || grant.tips > tips
            || (grant.expires != 0
                && grant.expires > s.height.saturating_add(s.params.prompt_life_blocks))
        {
            return Err(Refusal::OverCeiling);
        }
    }
    grant_now(s, account, grant, prompted)
}

/// Authorises a waiting grant whose height has come (`owners::settle`).
pub(crate) fn grant(s: &mut State, account: AccountId, grant: &KeyGrant) -> Result<(), Refusal> {
    well_formed(&account, grant, s.height, s.params.key_life_blocks)?;
    // It waited and could be cancelled, so it is not held to what a prompt grants at once.
    grant_now(s, account, grant, false)
}

/// Puts a well-formed grant in the account's ring.
fn grant_now(
    s: &mut State,
    account: AccountId,
    grant: &KeyGrant,
    prompted: bool,
) -> Result<(), Refusal> {
    let height = s.height;
    let most = s.params.keys_most as usize;
    let mut ring = s.keys.get(&account).cloned().unwrap_or_default();
    // Keys that have expired make room. Their nonces raise the floor as a revocation would.
    let mut floor = ring.floor;
    ring.keys.retain(|k| {
        let keep = k.key == grant.key || !is_expired(height, k.expires);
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
        live.prompted = prompted;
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
            prompted,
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
    authorised(&account, signed, by)?;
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
