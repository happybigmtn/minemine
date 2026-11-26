//! The byte form of the money kernel's transactions and of its state's leaves.
//!
//! The kernel has no encoding of its own (`docs/build/KERNEL.md`, section 11, row 1), so the node
//! defines one here. Every leaf of the kernel's state is written field by field in the order the
//! kernel declares it; nothing is taken from a debug format.
use crate::codec::{Reader, Writer};
pub use crate::custody_codec::{custody, read_custody};
use crate::custody_codec::{custody_call, read_custody_call};
use mine_kernel::{
    state::{
        BridgeIssuerMode, BridgeState, Hold, LaneUse, LossClaimConfig, Notice, OracleFeedState,
        Season1PointsState, Seat, Session, Share, StorageDeposit, Table, ValidatorBond, Waiting,
    },
    Account, AccountId, Asset, AssetId, Authoriser, Authority, Change, EmberRule, Forward,
    FwdBank, FwdObligation, GameId, Instructions, KeyGrant, KeyRing, Lobby, Owner, OwnerChange,
    OwnerSet, Payee, Pending, PlaceHolder, Position, Prompted, SessionKey, Settled, Side, Stake,
    StakeToken, State, TableKind, TxBody, VaultStatus,
};

/// The version of the leaf that holds an account's session keys. A leaf that begins with
/// another byte is not read.
const KEYS_VERSION: u8 = 1;
/// The tag of the authoriser an account begins with: the one owner it is named by. Another
/// kind takes a tag of its own, and whatever it needs follows the tag (`docs/build/KEYS.md`).
const BY_ACCOUNT_KEY: u8 = 0;
/// The tag of an authoriser that is the owners the account has written down, which follow it
/// (`docs/build/WALLET.md`).
const BY_OWNERS: u8 = 2;
/// The tag of an owner that is a plain ed25519 key: 32 bytes follow.
pub const OWNER_KEY: u8 = 1;
/// The tag of an owner that is a passkey: its compressed P-256 key, 33 bytes, follows.
pub const OWNER_PASSKEY: u8 = 2;

/// An owner: its kind and its key.
pub fn owner(w: &mut Writer, o: &Owner) {
    match o {
        Owner::Key(key) => {
            w.u8(OWNER_KEY);
            w.fixed(key);
        }
        Owner::Passkey(key) => {
            w.u8(OWNER_PASSKEY);
            w.fixed(key);
        }
    }
}

/// An owner from its bytes. Whether a passkey's 33 bytes are a point is the proof's matter:
/// one that is not can never sign.
pub fn read_owner(r: &mut Reader<'_>) -> Option<Owner> {
    match r.u8()? {
        OWNER_KEY => Some(Owner::Key(r.arr()?)),
        OWNER_PASSKEY => Some(Owner::Passkey(r.arr()?)),
        _ => None,
    }
}

fn grant(w: &mut Writer, g: &KeyGrant) {
    w.fixed(&g.key.0);
    w.u8(g.scope);
    w.u128(g.limit);
    w.u128(g.tips);
    w.u64(g.expires);
}

fn read_grant(r: &mut Reader<'_>) -> Option<KeyGrant> {
    Some(KeyGrant {
        key: AccountId(r.arr()?),
        scope: r.u8()?,
        limit: r.u128()?,
        tips: r.u128()?,
        expires: r.u64()?,
    })
}

/// An account's written owners: a count and each owner, then what waits (0 nothing; 1 an
/// owner to add; 2 an owner to remove; 3 a session key's grant) with the height it holds from and
/// the owner that asked.
fn owner_set(w: &mut Writer, set: &OwnerSet) {
    w.u8(set.owners.len() as u8);
    for o in &set.owners {
        owner(w, o);
    }
    match &set.pending {
        None => w.u8(0),
        Some(Pending { change, lands, by }) => {
            match change {
                OwnerChange::Add(o) => {
                    w.u8(1);
                    owner(w, o);
                }
                OwnerChange::Remove(o) => {
                    w.u8(2);
                    owner(w, o);
                }
                OwnerChange::Grant(g) => {
                    w.u8(3);
                    grant(w, g);
                }
            }
            w.u64(*lands);
            owner(w, by);
        }
    }
}

fn read_owner_set(r: &mut Reader<'_>) -> Option<OwnerSet> {
    let mut owners = Vec::new();
    for _ in 0..r.u8()? {
        owners.push(read_owner(r)?);
    }
    let change = match r.u8()? {
        0 => None,
        1 => Some(OwnerChange::Add(read_owner(r)?)),
        2 => Some(OwnerChange::Remove(read_owner(r)?)),
        3 => Some(OwnerChange::Grant(read_grant(r)?)),
        _ => return None,
    };
    let pending = match change {
        None => None,
        Some(change) => Some(Pending {
            change,
            lands: r.u64()?,
            by: read_owner(r)?,
        }),
    };
    Some(OwnerSet { owners, pending })
}

fn authority(w: &mut Writer, by: &Authority) {
    match by {
        Authority::AccountKey => w.u8(BY_ACCOUNT_KEY),
    }
}

fn read_authority(r: &mut Reader<'_>) -> Option<Authority> {
    match r.u8()? {
        BY_ACCOUNT_KEY => Some(Authority::AccountKey),
        _ => None,
    }
}

/// The leaf of an account's session keys: a version, who may change them, the floor under a
/// new key's nonce, and each key with its terms and its counts.
pub fn keys(ring: &KeyRing) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(KEYS_VERSION);
    match &ring.authoriser {
        Authoriser::AccountKey => w.u8(BY_ACCOUNT_KEY),
        Authoriser::Owners(set) => {
            w.u8(BY_OWNERS);
            owner_set(&mut w, set);
        }
    }
    w.u64(ring.floor);
    w.u64(ring.prompted.day);
    w.u128(ring.prompted.spent);
    w.u128(ring.prompted.tipped);
    w.u64(ring.spare_epoch);
    w.u32(ring.spare);
    w.count(ring.keys.len());
    for k in &ring.keys {
        w.fixed(&k.key.0);
        w.u8(k.scope);
        w.u128(k.limit);
        w.u128(k.tips);
        w.u64(k.expires);
        w.u64(k.nonce);
        w.u64(k.day);
        w.u128(k.spent);
        w.u128(k.tipped);
        w.u64(k.general_epoch);
        w.u32(k.general);
        w.bool(k.prompted);
    }
    w.0
}

/// The bytes one session key takes in its account's leaf.
pub const SESSION_KEY_BYTES: usize = 32 + 1 + 16 + 16 + 8 + 8 + 8 + 16 + 16 + 8 + 4 + 1;

/// An account's session keys from their leaf.
pub fn read_keys(leaf: &[u8]) -> Option<KeyRing> {
    let mut r = Reader::new(leaf);
    if r.u8()? != KEYS_VERSION {
        return None;
    }
    let authoriser = match r.u8()? {
        BY_ACCOUNT_KEY => Authoriser::AccountKey,
        BY_OWNERS => Authoriser::Owners(read_owner_set(&mut r)?),
        _ => return None,
    };
    let floor = r.u64()?;
    let prompted = Prompted {
        day: r.u64()?,
        spent: r.u128()?,
        tipped: r.u128()?,
    };
    let (spare_epoch, spare) = (r.u64()?, r.u32()?);
    let mut keys = Vec::new();
    for _ in 0..r.count_of(SESSION_KEY_BYTES)? {
        keys.push(SessionKey {
            key: AccountId(r.arr()?),
            scope: r.u8()?,
            limit: r.u128()?,
            tips: r.u128()?,
            expires: r.u64()?,
            nonce: r.u64()?,
            day: r.u64()?,
            spent: r.u128()?,
            tipped: r.u128()?,
            general_epoch: r.u64()?,
            general: r.u32()?,
            prompted: r.bool()?,
        });
    }
    r.done().then_some(KeyRing {
        authoriser,
        floor,
        keys,
        prompted,
        spare_epoch,
        spare,
    })
}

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
        TxBody::Custody(call) => {
            w.u8(50);
            custody_call(w, call);
        }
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
        // Both begin with the tag of the right presented, so that another kind of authoriser
        // is another tag and what it carries, and the grant after it is unchanged.
        TxBody::Authorise { by, grant: g } => {
            w.u8(15);
            authority(w, by);
            grant(w, g);
        }
        TxBody::RevokeKey { by, key } => {
            w.u8(16);
            authority(w, by);
            w.fixed(&key.0);
        }
        TxBody::AddOwner { owner: o } => {
            w.u8(17);
            owner(w, o);
        }
        TxBody::RemoveOwner { owner: o } => {
            w.u8(18);
            owner(w, o);
        }
        TxBody::CancelOwnerChange => w.u8(19),
        TxBody::AuthoriseLater { grant: g } => {
            w.u8(20);
            grant(w, g);
        }
        TxBody::HouseBet {
            round,
            game,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            long,
            shared,
            returns,
            feed,
            hand,
        } => {
            w.u8(25);
            w.u64(*round);
            w.u32(game.0);
            w.u128(*stake);
            w.u128(*most_stake);
            w.u128(*max_profit);
            w.u128(*cost);
            w.u128(*cost_frac);
            w.bool(*long);
            match shared {
                None => w.u8(0),
                Some(id) => {
                    w.u8(1);
                    w.u64(*id);
                }
            }
            amounts(w, returns);
            w.u128(*feed);
            match hand {
                None => w.u8(0),
                Some(h) => {
                    w.u8(1);
                    w.u64(*h);
                }
            }
        }

        TxBody::HouseClaim => w.u8(26),
        TxBody::HearthGive { amount } => {
            w.u8(27);
            w.u128(*amount);
        }
        TxBody::HearthTake => w.u8(28),
        TxBody::HearthLeave { amount } => {
            w.u8(29);
            w.u128(*amount);
        }
        TxBody::FwdOpen {
            side: s,
            mine,
            least,
        } => {
            w.u8(21);
            side(w, *s);
            w.u128(*mine);
            w.u128(*least);
        }
        TxBody::FwdClose {
            side: s,
            shares,
            least,
        } => {
            w.u8(22);
            side(w, *s);
            w.u128(*shares);
            w.u128(*least);
        }
        TxBody::FwdClaim => w.u8(23),
        TxBody::FwdPayOut { account } => {
            w.u8(24);
            w.fixed(&account.0);
        }
        TxBody::PoolClaim { business } => {
            w.u8(30);
            w.u32(business.0);
        }
        TxBody::PoolCollect { business, claim } => {
            w.u8(31);
            w.u32(business.0);
            w.u64(*claim);
        }
        TxBody::PoolFund { business, amount } => {
            w.u8(32);
            w.u32(business.0);
            w.u128(*amount);
        }
        TxBody::Perp { call } => {
            w.u8(33);
            perp_user_call(w, call);
        }
        TxBody::PoolPayPayable { business, payee } => {
            w.u8(34);
            w.u32(business.0);
            payee_ref(w, payee);
        }
        TxBody::HouseFund { amount } => {
            w.u8(35);
            w.u128(*amount);
        }
        TxBody::FwdFund { amount } => {
            w.u8(36);
            w.u128(*amount);
        }
        TxBody::FwdHouseOpen {
            id,
            side: s,
            margin,
            max_profit,
        } => {
            w.u8(37);
            w.u64(*id);
            side(w, *s);
            w.u128(*margin);
            w.u128(*max_profit);
        }
        TxBody::ArtMint {
            release,
            count,
            max_cost,
        } => {
            w.u8(38);
            w.u32(*release);
            w.u8(*count);
            w.u128(*max_cost);
        }
        TxBody::ArtBurn {
            release,
            serial,
            min_proceeds,
        } => {
            w.u8(39);
            w.u32(*release);
            w.u32(*serial);
            w.u128(*min_proceeds);
        }
        TxBody::ArtTransfer {
            release,
            serial,
            to,
        } => {
            w.u8(40);
            w.u32(*release);
            w.u32(*serial);
            w.fixed(&to.0);
        }
        TxBody::ArtList {
            release,
            serial,
            ask,
        } => {
            w.u8(41);
            w.u32(*release);
            w.u32(*serial);
            w.u128(*ask);
        }
        TxBody::ArtUnlist { release, serial } => {
            w.u8(42);
            w.u32(*release);
            w.u32(*serial);
        }
        TxBody::ArtBuy {
            release,
            serial,
            max_price,
        } => {
            w.u8(43);
            w.u32(*release);
            w.u32(*serial);
            w.u128(*max_price);
        }
        TxBody::SpotAddLiquidity {
            asset: a,
            mine_amount,
            token_amount,
            min_lp,
        } => {
            w.u8(44);
            spot_asset(w, *a);
            w.u128(*mine_amount);
            w.u128(*token_amount);
            w.u128(*min_lp);
        }
        TxBody::SpotRemoveLiquidity {
            asset: a,
            lp_shares,
            min_mine,
            min_token,
        } => {
            w.u8(45);
            spot_asset(w, *a);
            w.u128(*lp_shares);
            w.u128(*min_mine);
            w.u128(*min_token);
        }
        TxBody::SpotSwap {
            asset: a,
            side: s,
            amount,
            min_out,
        } => {
            w.u8(46);
            spot_asset(w, *a);
            spot_side(w, *s);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::SpotSetLimit {
            asset: a,
            side: s,
            amount,
            min_out,
        } => {
            w.u8(47);
            spot_asset(w, *a);
            spot_side(w, *s);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::SpotCancelLimit { asset: a } => {
            w.u8(48);
            spot_asset(w, *a);
        }
        TxBody::SpotClaimLpRewards { asset: a } => {
            w.u8(81);
            spot_asset(w, *a);
        }
        TxBody::MemeSwap {
            side: way,
            amount,
            min_out,
        } => {
            w.u8(64);
            side(w, *way);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::ArtReveal { release, serial } => {
            w.u8(49);
            w.u32(*release);
            w.u32(*serial);
        }
        TxBody::TransferAsset { asset, to, amount } => {
            w.u8(51);
            w.u32(asset.0);
            w.fixed(&to.0);
            w.u128(*amount);
        }
        TxBody::BridgeBurn {
            asset,
            amount,
            l1_recipient,
        } => {
            w.u8(52);
            w.u32(asset.0);
            w.u128(*amount);
            w.fixed(l1_recipient);
        }
        TxBody::ClaimLossAirdrop {
            index,
            amount,
            verified_volume,
            verified_loss,
            proof,
        } => {
            w.u8(53);
            w.u32(*index);
            w.u128(*amount);
            w.u128(*verified_volume);
            w.u128(*verified_loss);
            w.count(proof.len());
            for node in proof {
                w.fixed(node);
            }
        }
        TxBody::SweepExpired { kind, key } => {
            w.u8(54);
            w.u8(*kind);
            w.bytes(key);
        }
        TxBody::VeLock {
            token,
            amount,
            months,
            auto_extend,
        } => {
            w.u8(66);
            w.u8(token.tag());
            w.u128(*amount);
            w.u8(*months);
            w.bool(*auto_extend);
        }
        TxBody::VeExtend { token, months } => {
            w.u8(67);
            w.u8(token.tag());
            w.u8(*months);
        }
        TxBody::VeSetAutoExtend { token, enabled } => {
            w.u8(68);
            w.u8(token.tag());
            w.bool(*enabled);
        }
        TxBody::VeWithdraw { token } => {
            w.u8(69);
            w.u8(token.tag());
        }
        TxBody::VeClaim { token } => {
            w.u8(70);
            w.u8(token.tag());
        }
        TxBody::TransferToken { token, to, amount } => {
            w.u8(71);
            w.u8(token.tag());
            w.fixed(&to.0);
            w.u128(*amount);
        }
        TxBody::VaultFund { amount } => {
            w.u8(72);
            w.u128(*amount);
        }
        TxBody::SpotLadderTrade {
            asset: a,
            side: s,
            amount,
            min_out,
        } => {
            w.u8(73);
            spot_asset(w, *a);
            spot_side(w, *s);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::SpotSetQuote {
            asset: a,
            bid_mine,
            bid_price,
            ask_tokens,
            ask_price,
        } => {
            w.u8(74);
            spot_asset(w, *a);
            w.u128(*bid_mine);
            w.u128(*bid_price);
            w.u128(*ask_tokens);
            w.u128(*ask_price);
        }
        TxBody::SpotCancelQuote { asset: a } => {
            w.u8(75);
            spot_asset(w, *a);
        }
        TxBody::SpotTakeQuote {
            asset: a,
            maker,
            side: s,
            amount,
            min_out,
        } => {
            w.u8(76);
            spot_asset(w, *a);
            w.fixed(&maker.0);
            spot_side(w, *s);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::OddsPlaceOrder {
            market_id,
            side: s,
            outcome,
            price_bps,
            shares,
        } => {
            w.u8(77);
            w.u32(*market_id);
            odds_side(w, *s);
            odds_outcome(w, *outcome);
            w.u32(*price_bps);
            w.u128(*shares);
        }
        TxBody::OddsCancelOrder {
            market_id,
            order_id,
        } => {
            w.u8(78);
            w.u32(*market_id);
            w.u64(*order_id);
        }
        TxBody::OddsClaim { market_id } => {
            w.u8(79);
            w.u32(*market_id);
        }
        TxBody::ArtListCurvePlus {
            release,
            serial,
            premium,
        } => {
            w.u8(80);
            w.u32(*release);
            w.u32(*serial);
            w.u128(*premium);
        }
        TxBody::GradCommitAsk {
            asset: a,
            commit_hash,
            lock_qty,
        } => {
            w.u8(82);
            spot_asset(w, *a);
            w.fixed(commit_hash);
            w.u128(*lock_qty);
        }
        TxBody::GradRevealAsk {
            asset: a,
            ask_price,
            qty,
            salt,
        } => {
            w.u8(83);
            spot_asset(w, *a);
            w.u128(*ask_price);
            w.u128(*qty);
            w.fixed(salt);
        }
        TxBody::MemeOpenAuction {
            ticker,
            opening_bid_wei,
        } => {
            w.u8(84);
            w.bytes(ticker.as_bytes());
            w.u128(*opening_bid_wei);
        }
        TxBody::MemeBid { ticker, bid_wei } => {
            w.u8(85);
            w.bytes(ticker.as_bytes());
            w.u128(*bid_wei);
        }
        TxBody::MemeFinalizeAuction { ticker } => {
            w.u8(86);
            w.bytes(ticker.as_bytes());
        }
        TxBody::MemeTickerSwap {
            ticker,
            side: s,
            amount,
            min_out,
        } => {
            w.u8(87);
            w.bytes(ticker.as_bytes());
            side(w, *s);
            w.u128(*amount);
            w.u128(*min_out);
        }
        TxBody::ClaimSeason1Points {
            index,
            amount,
            proof,
        } => {
            w.u8(88);
            w.u32(*index);
            w.u128(*amount);
            w.count(proof.len());
            for node in proof {
                w.fixed(node);
            }
        }
    }
}

fn u256_limbs(w: &mut Writer, v: [u64; 4]) {
    for limb in v {
        w.u64(limb);
    }
}

fn read_u256_limbs(r: &mut Reader<'_>) -> Option<[u64; 4]> {
    Some([r.u64()?, r.u64()?, r.u64()?, r.u64()?])
}

/// Encodes a [`VePool`] leaf.
pub fn ve_pool(p: &mine_kernel::staking::VePool) -> Vec<u8> {
    let mine_kernel::staking::VePool {
        total_locked,
        pending_fees,
        settled_fees,
        claimed_fees,
        last_settled_epoch,
        last_total_weight,
        odd_to_mine,
        stream_reservoir,
        stream_per_epoch,
        next_settle_epoch,
        active_bias,
        active_slope,
        acc_r,
        acc_er,
        materialized_fees,
    } = *p;
    let mut w = Writer::default();
    w.u128(total_locked);
    w.u128(pending_fees);
    w.u128(settled_fees);
    w.u128(claimed_fees);
    w.u64(last_settled_epoch);
    w.u128(last_total_weight);
    w.bool(odd_to_mine);
    w.u128(stream_reservoir);
    w.u128(stream_per_epoch);
    w.u64(next_settle_epoch);
    u256_limbs(&mut w, active_bias);
    u256_limbs(&mut w, active_slope);
    u256_limbs(&mut w, acc_r);
    u256_limbs(&mut w, acc_er);
    w.u128(materialized_fees);
    w.0
}

/// Reads a [`VePool`] leaf.
pub fn read_ve_pool(bytes: &[u8]) -> Option<mine_kernel::staking::VePool> {
    let mut r = Reader::new(bytes);
    let total_locked = r.u128()?;
    let pending_fees = r.u128()?;
    let settled_fees = r.u128()?;
    let claimed_fees = r.u128()?;
    let last_settled_epoch = r.u64()?;
    let last_total_weight = r.u128()?;
    let odd_to_mine = r.bool()?;
    let stream_reservoir = if r.done() { 0 } else { r.u128()? };
    let stream_per_epoch = if r.done() { 0 } else { r.u128()? };
    let next_settle_epoch = if r.done() { 0 } else { r.u64()? };
    let active_bias = if r.done() { [0; 4] } else { read_u256_limbs(&mut r)? };
    let active_slope = if r.done() { [0; 4] } else { read_u256_limbs(&mut r)? };
    let acc_r = if r.done() { [0; 4] } else { read_u256_limbs(&mut r)? };
    let acc_er = if r.done() { [0; 4] } else { read_u256_limbs(&mut r)? };
    let materialized_fees = if r.done() { 0 } else { r.u128()? };
    let p = mine_kernel::staking::VePool {
        total_locked,
        pending_fees,
        settled_fees,
        claimed_fees,
        last_settled_epoch,
        last_total_weight,
        odd_to_mine,
        stream_reservoir,
        stream_per_epoch,
        next_settle_epoch,
        active_bias,
        active_slope,
        acc_r,
        acc_er,
        materialized_fees,
    };
    r.done().then_some(p)
}

/// Encodes a [`VeLock`] leaf.
pub fn ve_lock(l: &mine_kernel::staking::VeLock) -> Vec<u8> {
    let mine_kernel::staking::VeLock {
        amount,
        unlock_ms,
        auto_extend,
        eligible_epoch,
        claimable_mine,
        pending_amount,
        pending_eligible_epoch,
        next_earn_epoch,
        origin,
        loss_claim_amount,
    } = *l;
    let mut w = Writer::default();
    w.u128(amount);
    w.u64(unlock_ms);
    w.bool(auto_extend);
    w.u64(eligible_epoch);
    w.u128(claimable_mine);
    w.u128(pending_amount);
    w.u64(pending_eligible_epoch);
    w.u64(next_earn_epoch);
    w.u8(origin.as_u8());
    w.u128(loss_claim_amount);
    w.0
}

/// Reads a [`VeLock`] leaf.
pub fn read_ve_lock(bytes: &[u8]) -> Option<mine_kernel::staking::VeLock> {
    let mut r = Reader::new(bytes);
    let amount = r.u128()?;
    let unlock_ms = r.u64()?;
    let auto_extend = r.bool()?;
    let eligible_epoch = r.u64()?;
    let claimable_mine = r.u128()?;
    let pending_amount = if r.done() { 0 } else { r.u128()? };
    let pending_eligible_epoch = if r.done() { 0 } else { r.u64()? };
    let next_earn_epoch = if r.done() { 0 } else { r.u64()? };
    let origin = if r.done() {
        mine_kernel::LockOrigin::Standard
    } else {
        mine_kernel::LockOrigin::from_u8(r.u8()?)?
    };
    let loss_claim_amount = if r.done() { 0 } else { r.u128()? };
    let l = mine_kernel::staking::VeLock {
        amount,
        unlock_ms,
        auto_extend,
        eligible_epoch,
        claimable_mine,
        pending_amount,
        pending_eligible_epoch,
        next_earn_epoch,
        origin,
        loss_claim_amount,
    };
    r.done().then_some(l)
}

/// Encodes a [`VeEpochDelta`] leaf.
pub fn ve_epoch_delta(d: &mine_kernel::staking::VeEpochDelta) -> Vec<u8> {
    let mine_kernel::staking::VeEpochDelta {
        bias_add,
        bias_sub,
        slope_add,
        slope_sub,
        snapshot_refs,
    } = *d;
    let mut w = Writer::default();
    u256_limbs(&mut w, bias_add);
    u256_limbs(&mut w, bias_sub);
    u256_limbs(&mut w, slope_add);
    u256_limbs(&mut w, slope_sub);
    w.u64(snapshot_refs);
    w.0
}

/// Reads a [`VeEpochDelta`] leaf.
pub fn read_ve_epoch_delta(bytes: &[u8]) -> Option<mine_kernel::staking::VeEpochDelta> {
    let mut r = Reader::new(bytes);
    let d = mine_kernel::staking::VeEpochDelta {
        bias_add: read_u256_limbs(&mut r)?,
        bias_sub: read_u256_limbs(&mut r)?,
        slope_add: read_u256_limbs(&mut r)?,
        slope_sub: read_u256_limbs(&mut r)?,
        snapshot_refs: r.u64()?,
    };
    r.done().then_some(d)
}

/// Encodes a [`VeEpochSnapshot`] leaf.
pub fn ve_epoch_snapshot(s: &mine_kernel::staking::VeEpochSnapshot) -> Vec<u8> {
    let mine_kernel::staking::VeEpochSnapshot {
        acc_r,
        acc_er,
        refs,
    } = *s;
    let mut w = Writer::default();
    u256_limbs(&mut w, acc_r);
    u256_limbs(&mut w, acc_er);
    w.u64(refs);
    w.0
}

/// Reads a [`VeEpochSnapshot`] leaf.
pub fn read_ve_epoch_snapshot(bytes: &[u8]) -> Option<mine_kernel::staking::VeEpochSnapshot> {
    let mut r = Reader::new(bytes);
    let s = mine_kernel::staking::VeEpochSnapshot {
        acc_r: read_u256_limbs(&mut r)?,
        acc_er: read_u256_limbs(&mut r)?,
        refs: r.u64()?,
    };
    r.done().then_some(s)
}

fn side(w: &mut Writer, s: Side) {
    w.u8(match s {
        Side::Buy => 0,
        Side::Sell => 1,
    });
}

fn read_side(r: &mut Reader<'_>) -> Option<Side> {
    match r.u8()? {
        0 => Some(Side::Buy),
        1 => Some(Side::Sell),
        _ => None,
    }
}

/// The leaf of the forward on MINE's launch price: `State::forward`, field by field, and the
/// rewards not yet paid. A client reads the contract, the pool, the daily prices and the bank
/// from it ([`read_forward`]).
pub fn forward(s: &State) -> Vec<u8> {
    let Forward {
        contract,
        open,
        opened_day,
        day,
        floor,
        set,
        sets,
        pot,
        owed,
        held_buy,
        held_sell,
        pool_buy,
        pool_sell,
        kept_buy,
        kept_sell,
        pool_in,
        doubled,
        started,
        listed,
        depth_due,
        depth_slice,
        step_days,
        step_due,
        steps,
        maker,
        bank,
        day_units,
        day_mine,
        day_twap_sum_hi,
        day_twap_sum,
        day_twap_weight,
        day_twap_count,
        prices,
        last_price,
        last_floor,
        last_set,
        vault_status,
        vault_allocation,
        vault_income,
        vault_paid,
        vault_distributed,
        maker_to_pot,
        maker_from_pot,
        queue_debt,
        queue_head,
        queue_tail,
        open_profit,
        next_obligation,
    } = &s.forward;
    let mut w = Writer::default();
    w.u32(*contract);
    w.bool(*open);
    w.u64(*opened_day);
    w.u64(*day);
    for v in [
        floor, set, sets, pot, owed, held_buy, held_sell, pool_buy, pool_sell, kept_buy, kept_sell,
        pool_in,
    ] {
        w.u128(*v);
    }
    w.bool(*doubled);
    w.u32(*steps);
    w.u128(*maker);
    let FwdBank {
        mine,
        buy,
        sell,
        busy,
        traded,
    } = bank;
    w.u128(*mine);
    w.u128(*buy);
    w.u128(*sell);
    w.bool(*busy);
    w.u64(*traded);
    w.u128(*day_units);
    w.u128(*day_mine);
    w.count(prices.len());
    for price in prices {
        w.u128(*price);
    }
    w.u128(*last_price);
    w.u128(*last_floor);
    w.u128(*last_set);
    w.u128(s.rewards);
    // Added after the review of 2026-11-13, at the leaf's end.
    w.bool(*started);
    w.u128(*listed);
    w.u128(*depth_due);
    w.u128(*depth_slice);
    w.u32(*step_days);
    w.bool(*step_due);
    // Bankruptcy-remote NDF house vault state (D-305), at the leaf's end.
    w.u8(vault_status.as_u8());
    for v in [
        vault_allocation,
        vault_income,
        vault_paid,
        vault_distributed,
        maker_to_pot,
        maker_from_pot,
        queue_debt,
        open_profit,
    ] {
        w.u128(*v);
    }
    w.u64(*queue_head);
    w.u64(*queue_tail);
    w.u64(*next_obligation);
    w.u128(*day_twap_sum);
    w.u64(*day_twap_count);
    w.u128(*day_twap_sum_hi);
    w.u128(*day_twap_weight);
    w.0
}

/// The forward and the rewards not yet paid, from their leaf.
pub fn read_forward(leaf: &[u8]) -> Option<(Forward, u128)> {
    let mut r = Reader::new(leaf);
    let (contract, open, opened_day, day) = (r.u32()?, r.bool()?, r.u64()?, r.u64()?);
    let mut n = [0u128; 12];
    for v in n.iter_mut() {
        *v = r.u128()?;
    }
    let [floor, set, sets, pot, owed, held_buy, held_sell, pool_buy, pool_sell, kept_buy, kept_sell, pool_in] =
        n;
    let (doubled, steps, maker) = (r.bool()?, r.u32()?, r.u128()?);
    let bank = FwdBank {
        mine: r.u128()?,
        buy: r.u128()?,
        sell: r.u128()?,
        busy: r.bool()?,
        traded: r.u64()?,
    };
    let (day_units, day_mine) = (r.u128()?, r.u128()?);
    let mut prices = Vec::new();
    for _ in 0..r.count_of(16)? {
        prices.push(r.u128()?);
    }
    let (last_price, last_floor, last_set) = (r.u128()?, r.u128()?, r.u128()?);
    let rewards = r.u128()?;
    let started = r.bool()?;
    let listed = r.u128()?;
    let depth_due = r.u128()?;
    let depth_slice = r.u128()?;
    let step_days = r.u32()?;
    let step_due = r.bool()?;
    let vault_status = VaultStatus::from_u8(r.u8()?)?;
    let vault_allocation = r.u128()?;
    let vault_income = r.u128()?;
    let vault_paid = r.u128()?;
    let vault_distributed = r.u128()?;
    let maker_to_pot = r.u128()?;
    let maker_from_pot = r.u128()?;
    let queue_debt = r.u128()?;
    let open_profit = r.u128()?;
    let queue_head = r.u64()?;
    let queue_tail = r.u64()?;
    let next_obligation = r.u64()?;
    let day_twap_sum = if r.done() { 0 } else { r.u128()? };
    let day_twap_count = if r.done() { 0 } else { r.u64()? };
    let day_twap_sum_hi = if r.done() { 0 } else { r.u128()? };
    let day_twap_weight = if r.done() { 0 } else { r.u128()? };
    let f = Forward {
        started,
        listed,
        depth_due,
        depth_slice,
        step_days,
        step_due,
        vault_status,
        vault_allocation,
        vault_income,
        vault_paid,
        vault_distributed,
        maker_to_pot,
        maker_from_pot,
        queue_debt,
        queue_head,
        queue_tail,
        open_profit,
        next_obligation,
        contract,
        open,
        opened_day,
        day,
        floor,
        set,
        sets,
        pot,
        owed,
        held_buy,
        held_sell,
        pool_buy,
        pool_sell,
        kept_buy,
        kept_sell,
        pool_in,
        doubled,
        steps,
        maker,
        bank,
        day_units,
        day_mine,
        day_twap_sum_hi,
        day_twap_sum,
        day_twap_weight,
        day_twap_count,
        prices,
        last_price,
        last_floor,
        last_set,
    };
    r.done().then_some((f, rewards))
}

/// An open NDF house obligation: its leaf.
pub fn fwd_obligation(o: &FwdObligation) -> Vec<u8> {
    let FwdObligation {
        account,
        side: s,
        contract,
        margin,
        max_profit,
        opened_ms,
    } = o;
    let mut w = Writer::default();
    w.fixed(&account.0);
    side(&mut w, *s);
    w.u32(*contract);
    w.u128(*margin);
    w.u128(*max_profit);
    w.u64(*opened_ms);
    w.0
}

/// An open NDF house obligation, from its leaf.
pub fn read_fwd_obligation(leaf: &[u8]) -> Option<FwdObligation> {
    let mut r = Reader::new(leaf);
    let o = FwdObligation {
        account: AccountId(r.arr()?),
        side: read_side(&mut r)?,
        contract: r.u32()?,
        margin: r.u128()?,
        max_profit: r.u128()?,
        opened_ms: r.u64()?,
    };
    r.done().then_some(o)
}

/// An account's shares of the forward: its leaf.
pub fn position(p: &Position) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(p.contract);
    w.u128(p.buy);
    w.u128(p.sell);
    w.u128(p.set);
    w.0
}

/// An account's shares of the forward, from their leaf.
pub fn read_position(leaf: &[u8]) -> Option<Position> {
    let mut r = Reader::new(leaf);
    let p = Position {
        contract: r.u32()?,
        buy: r.u128()?,
        sell: r.u128()?,
        set: r.u128()?,
    };
    r.done().then_some(p)
}

/// A settled contract that still has positions to pay: its leaf.
pub fn settled(x: &Settled) -> Vec<u8> {
    let mut w = Writer::default();
    for v in [x.price, x.floor, x.set, x.buy, x.sell, x.owed, x.pot] {
        w.u128(v);
    }
    w.0
}

/// A settled contract, from its leaf.
pub fn read_settled(leaf: &[u8]) -> Option<Settled> {
    let mut r = Reader::new(leaf);
    let x = Settled {
        price: r.u128()?,
        floor: r.u128()?,
        set: r.u128()?,
        buy: r.u128()?,
        sell: r.u128()?,
        owed: r.u128()?,
        pot: r.u128()?,
    };
    r.done().then_some(x)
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
        15 => TxBody::Authorise {
            by: read_authority(r)?,
            grant: read_grant(r)?,
        },
        16 => TxBody::RevokeKey {
            by: read_authority(r)?,
            key: AccountId(r.arr()?),
        },
        17 => TxBody::AddOwner {
            owner: read_owner(r)?,
        },
        18 => TxBody::RemoveOwner {
            owner: read_owner(r)?,
        },
        19 => TxBody::CancelOwnerChange,
        20 => TxBody::AuthoriseLater {
            grant: read_grant(r)?,
        },
        25 => TxBody::HouseBet {
            round: r.u64()?,
            game: mine_kernel::GameId(r.u32()?),
            stake: r.u128()?,
            most_stake: r.u128()?,
            max_profit: r.u128()?,
            cost: r.u128()?,
            cost_frac: r.u128()?,
            long: r.bool()?,
            shared: match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            },
            returns: read_amounts(r)?,
            feed: r.u128()?,
            hand: match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            },
        },

        26 => TxBody::HouseClaim,
        27 => TxBody::HearthGive { amount: r.u128()? },
        28 => TxBody::HearthTake,
        29 => TxBody::HearthLeave { amount: r.u128()? },
        21 => TxBody::FwdOpen {
            side: read_side(r)?,
            mine: r.u128()?,
            least: r.u128()?,
        },
        22 => TxBody::FwdClose {
            side: read_side(r)?,
            shares: r.u128()?,
            least: r.u128()?,
        },
        23 => TxBody::FwdClaim,
        24 => TxBody::FwdPayOut {
            account: AccountId(r.arr()?),
        },
        30 => TxBody::PoolClaim {
            business: mine_kernel::BusinessId(r.u32()?),
        },
        31 => TxBody::PoolCollect {
            business: mine_kernel::BusinessId(r.u32()?),
            claim: r.u64()?,
        },
        32 => TxBody::PoolFund {
            business: mine_kernel::BusinessId(r.u32()?),
            amount: r.u128()?,
        },
        33 => TxBody::Perp {
            call: read_perp_user_call(r)?,
        },
        34 => TxBody::PoolPayPayable {
            business: mine_kernel::BusinessId(r.u32()?),
            payee: read_payee_ref(r)?,
        },
        35 => TxBody::HouseFund { amount: r.u128()? },
        36 => TxBody::FwdFund { amount: r.u128()? },
        37 => TxBody::FwdHouseOpen {
            id: r.u64()?,
            side: read_side(r)?,
            margin: r.u128()?,
            max_profit: r.u128()?,
        },
        38 => TxBody::ArtMint {
            release: r.u32()?,
            count: r.u8()?,
            max_cost: r.u128()?,
        },
        39 => TxBody::ArtBurn {
            release: r.u32()?,
            serial: r.u32()?,
            min_proceeds: r.u128()?,
        },
        40 => TxBody::ArtTransfer {
            release: r.u32()?,
            serial: r.u32()?,
            to: AccountId(r.arr()?),
        },
        41 => TxBody::ArtList {
            release: r.u32()?,
            serial: r.u32()?,
            ask: r.u128()?,
        },
        42 => TxBody::ArtUnlist {
            release: r.u32()?,
            serial: r.u32()?,
        },
        43 => TxBody::ArtBuy {
            release: r.u32()?,
            serial: r.u32()?,
            max_price: r.u128()?,
        },
        44 => TxBody::SpotAddLiquidity {
            asset: read_spot_asset(r)?,
            mine_amount: r.u128()?,
            token_amount: r.u128()?,
            min_lp: r.u128()?,
        },
        45 => TxBody::SpotRemoveLiquidity {
            asset: read_spot_asset(r)?,
            lp_shares: r.u128()?,
            min_mine: r.u128()?,
            min_token: r.u128()?,
        },
        46 => TxBody::SpotSwap {
            asset: read_spot_asset(r)?,
            side: read_spot_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        47 => TxBody::SpotSetLimit {
            asset: read_spot_asset(r)?,
            side: read_spot_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        48 => TxBody::SpotCancelLimit {
            asset: read_spot_asset(r)?,
        },
        50 => TxBody::Custody(read_custody_call(r)?),
        64 => TxBody::MemeSwap {
            side: read_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        49 => TxBody::ArtReveal {
            release: r.u32()?,
            serial: r.u32()?,
        },
        51 => TxBody::TransferAsset {
            asset: AssetId(r.u32()?),
            to: AccountId(r.arr()?),
            amount: r.u128()?,
        },
        52 => TxBody::BridgeBurn {
            asset: AssetId(r.u32()?),
            amount: r.u128()?,
            l1_recipient: r.arr()?,
        },
        53 => {
            let index = r.u32()?;
            let amount = r.u128()?;
            let verified_volume = r.u128()?;
            let verified_loss = r.u128()?;
            let n = r.count_of(32)?;
            if n > 64 {
                return None;
            }
            let mut proof = Vec::with_capacity(n);
            for _ in 0..n {
                proof.push(r.arr()?);
            }
            TxBody::ClaimLossAirdrop {
                index,
                amount,
                verified_volume,
                verified_loss,
                proof,
            }
        }
        54 => TxBody::SweepExpired {
            kind: r.u8()?,
            key: r.bytes()?.to_vec(),
        },
        66 => TxBody::VeLock {
            token: StakeToken::from_tag(r.u8()?)?,
            amount: r.u128()?,
            months: r.u8()?,
            auto_extend: r.bool()?,
        },
        67 => TxBody::VeExtend {
            token: StakeToken::from_tag(r.u8()?)?,
            months: r.u8()?,
        },
        68 => TxBody::VeSetAutoExtend {
            token: StakeToken::from_tag(r.u8()?)?,
            enabled: r.bool()?,
        },
        69 => TxBody::VeWithdraw {
            token: StakeToken::from_tag(r.u8()?)?,
        },
        70 => TxBody::VeClaim {
            token: StakeToken::from_tag(r.u8()?)?,
        },
        71 => TxBody::TransferToken {
            token: StakeToken::from_tag(r.u8()?)?,
            to: AccountId(r.arr()?),
            amount: r.u128()?,
        },
        72 => TxBody::VaultFund { amount: r.u128()? },
        73 => TxBody::SpotLadderTrade {
            asset: read_spot_asset(r)?,
            side: read_spot_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        74 => TxBody::SpotSetQuote {
            asset: read_spot_asset(r)?,
            bid_mine: r.u128()?,
            bid_price: r.u128()?,
            ask_tokens: r.u128()?,
            ask_price: r.u128()?,
        },
        75 => TxBody::SpotCancelQuote {
            asset: read_spot_asset(r)?,
        },
        76 => TxBody::SpotTakeQuote {
            asset: read_spot_asset(r)?,
            maker: AccountId(r.arr()?),
            side: read_spot_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        77 => TxBody::OddsPlaceOrder {
            market_id: r.u32()?,
            side: read_odds_side(r)?,
            outcome: read_odds_outcome(r)?,
            price_bps: r.u32()?,
            shares: r.u128()?,
        },
        78 => TxBody::OddsCancelOrder {
            market_id: r.u32()?,
            order_id: r.u64()?,
        },
        79 => TxBody::OddsClaim {
            market_id: r.u32()?,
        },
        80 => TxBody::ArtListCurvePlus {
            release: r.u32()?,
            serial: r.u32()?,
            premium: r.u128()?,
        },
        81 => TxBody::SpotClaimLpRewards {
            asset: read_spot_asset(r)?,
        },
        82 => TxBody::GradCommitAsk {
            asset: read_spot_asset(r)?,
            commit_hash: r.arr()?,
            lock_qty: r.u128()?,
        },
        83 => TxBody::GradRevealAsk {
            asset: read_spot_asset(r)?,
            ask_price: r.u128()?,
            qty: r.u128()?,
            salt: r.arr()?,
        },
        84 => TxBody::MemeOpenAuction {
            ticker: r.string()?,
            opening_bid_wei: r.u128()?,
        },
        85 => TxBody::MemeBid {
            ticker: r.string()?,
            bid_wei: r.u128()?,
        },
        86 => TxBody::MemeFinalizeAuction {
            ticker: r.string()?,
        },
        87 => TxBody::MemeTickerSwap {
            ticker: r.string()?,
            side: read_side(r)?,
            amount: r.u128()?,
            min_out: r.u128()?,
        },
        88 => {
            let index = r.u32()?;
            let amount = r.u128()?;
            let n = r.count_of(32)?;
            if n > 64 {
                return None;
            }
            let mut proof = Vec::with_capacity(n);
            for _ in 0..n {
                proof.push(r.arr()?);
            }
            TxBody::ClaimSeason1Points {
                index,
                amount,
                proof,
            }
        }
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

/// An account's leaf. Every field of the account is named here, so a field the kernel gains
/// does not compile until it is written. The first five are what a client reads
/// ([`read_account_head`]) and stay first.
pub fn account(a: &Account) -> Vec<u8> {
    let Account {
        nonce,
        mine,
        bound,
        fresh,
        in_play,
        checked,
        debt,
        open_shares,
        embers,
        credits,
        credits_day,
        inviter,
        born_day,
        granted,
        light_day,
        instructions: standing,
        lane,
        play_week,
        play_weeks,
        week_heats,
        rake_paid,
        newcomer_drawn,
        active_day,
        lost_to_pool,
        won_from_pool,
        repaid,
        mining_days_mask,
        mining_last_day,
        faucet_refills_total,
        verified_losses,
        checked_mining_epochs,
        mining_allowance,
        mining_allowance_min,
    } = a;
    let mut w = Writer::default();
    w.u64(*nonce);
    w.u128(*mine);
    w.u128(*bound);
    w.u128(*embers);
    w.u128(*credits);
    opt_account(&mut w, inviter);
    w.u64(*born_day);
    w.bool(*granted);
    w.u64(*light_day);
    instructions(&mut w, standing);
    let LaneUse {
        general_epoch,
        general,
        enter_minute,
        enters,
        leave_window,
        leaves,
        received_epoch,
        received,
    } = *lane;
    w.u64(general_epoch);
    w.u32(general);
    w.u64(enter_minute);
    w.u32(enters);
    w.u64(leave_window);
    w.u32(leaves);
    w.u64(received_epoch);
    w.u128(received);
    for v in [fresh, in_play, checked, debt] {
        w.u128(*v);
    }
    w.u32(*open_shares);
    w.u64(*play_week);
    w.u8(*play_weeks);
    w.u32(*week_heats);
    w.u128(*rake_paid);
    w.u128(*newcomer_drawn);
    w.u64(*active_day);
    for v in [lost_to_pool, won_from_pool, repaid] {
        w.u128(*v);
    }
    w.u64(*credits_day);
    w.u32(*mining_days_mask);
    w.u64(*mining_last_day);
    w.u128(*faucet_refills_total);
    w.u128(*verified_losses);
    w.u64(*checked_mining_epochs);
    w.u128(*mining_allowance);
    w.u64(*mining_allowance_min);
    w.0
}

/// Where an account's mining fields begin in its leaf, counted from the end: `fresh`, `in_play`,
/// `checked`, `debt` and what follows them are of fixed length (including trailing `credits_day`,
/// `mining_days_mask`, `mining_last_day`, `faucet_refills_total`, `verified_losses`,
/// `checked_mining_epochs`).
const ACCOUNT_TAIL: usize = 4 * 16 + 4 + 8 + 1 + 4 + 16 + 16 + 8 + 3 * 16 + 8 + 4 + 8 + 16 + 16 + 8;

/// What a client reads of an account's unchecked MINE from its leaf: `fresh` (the part of its
/// ordinary MINE whose hour is not final), `in_play` (unchecked MINE it has spent) and `checked`
/// (all its MINE whose check passed). Mined MINE is ordinary MINE (decision 150); of its
/// unchecked part an account can spend only `checked - in_play` (decision 75).
pub fn read_account_unchecked(leaf: &[u8]) -> Option<(u128, u128, u128)> {
    let mut r = Reader::new(leaf.get(leaf.len().checked_sub(ACCOUNT_TAIL)?..)?);
    Some((r.u128()?, r.u128()?, r.u128()?))
}

/// What a client reads of whether an account has passed a check: its `checked` from its leaf.
/// Above zero, it has no first check to make (decision 138).
pub fn read_account_checked(leaf: &[u8]) -> Option<u128> {
    read_account_unchecked(leaf).map(|(_, _, checked)| checked)
}

/// What of an account's ordinary MINE it can spend now: all of it but the unchecked part past
/// what it may have in play (`mine_kernel`'s `State::debit`, decision 75).
pub fn spendable(mine: u128, fresh: u128, in_play: u128, checked: u128) -> u128 {
    let locked = fresh.saturating_sub(checked.saturating_sub(in_play));
    mine.saturating_sub(locked)
}

/// What a client reads from an account's leaf: its nonce, MINE, bound MINE, Embers and rake
/// credits. The leaf holds more; these are its first five fields.
pub fn read_account_head(leaf: &[u8]) -> Option<(u64, u128, u128, u128, u128)> {
    let mut r = Reader::new(leaf);
    Some((r.u64()?, r.u128()?, r.u128()?, r.u128()?, r.u128()?))
}

/// What a client reads of the island's market from the kernel's globals leaf: the pool, the
/// bank, the supply, and when. Amounts are in the smallest unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Market {
    /// The height of the block the leaf is of.
    pub height: u64,
    /// That block's time.
    pub time_ms: u64,
    /// The mining epoch (the hour) the chain is in.
    pub epoch: u64,
    /// The day.
    pub day: u64,
    /// MINE made in the pool at the first block.
    pub genesis: u128,
    /// MINE mined and checked.
    pub mined: u128,
    /// MINE credited to the treasury: one for one with what is mined.
    pub treasury_credit: u128,
    /// MINE burned.
    pub burned: u128,
    /// Embers made.
    pub embers: u128,
    /// Embers destroyed.
    pub embers_destroyed: u128,
    /// MINE of mining shares not yet checked.
    pub unchecked: u128,
    /// MINE of voided shares that could not be taken back, owed by the accounts that claimed it.
    pub owed: u128,
    /// Whether staking has opened.
    pub staking_open: bool,
    /// The pool's Embers.
    pub pool_embers: u128,
    /// The pool's MINE.
    pub pool_mine: u128,
    /// The bank's Embers.
    pub bank_embers: u128,
    /// MINE the bank has bought.
    pub bank_mine: u128,
    /// The bank's mood.
    pub bank_busy: bool,
    /// The epoch of the last beacon the bank traded on, plus one; zero if none.
    pub bank_traded_epoch: u64,
    /// Embers not yet paid out as incentives.
    pub incentives: u128,
}

/// The market from the globals leaf ([`globals`]): the fields up to the incentives, in the
/// order `globals` writes them. The rest of the leaf is not read.
pub fn read_market(leaf: &[u8]) -> Option<Market> {
    market_from(&mut Reader::new(leaf))
}

/// The ladder from the globals leaf ([`globals`]): what the buy-ins stand at, and with them every
/// figure counted in lowest buy-ins, such as the most a passkey may grant a session key at once
/// (`State::prompt_ceilings`). Read past the market, in the order `globals` writes them.
pub fn read_ladder(leaf: &[u8]) -> Option<mine_kernel::state::Ladder> {
    let mut r = Reader::new(leaf);
    market_from(&mut r)?;
    // The revenue: eight sums, whether a day waits, the epoch it pays.
    for _ in 0..8 {
        r.u128()?;
    }
    r.bool()?;
    r.u64()?;
    // The ending.
    r.u64()?;
    r.bool()?;
    r.u64()?;
    for _ in 0..r.count_of(1)? {
        if r.u8()? == 2 {
            r.arr::<32>()?;
        }
    }
    for _ in 0..r.count_of(32)? {
        r.arr::<32>()?;
    }
    // The block's batch, empty between blocks.
    if r.count()? != 0 {
        return None;
    }
    Some(mine_kernel::state::Ladder {
        moves: r.u8()?,
        since_day: r.u64()?,
        share_sum: r.u128()?,
        minutes: r.u64()?,
    })
}

/// The active kernel `rules_version` from the globals leaf (`kg`).
pub fn read_rules_version(leaf: &[u8]) -> Option<u32> {
    let mut r = Reader::new(leaf);
    market_from(&mut r)?;
    for _ in 0..8 {
        r.u128()?;
    }
    r.bool()?;
    r.u64()?;
    r.u64()?;
    r.bool()?;
    r.u64()?;
    for _ in 0..r.count_of(1)? {
        if r.u8()? == 2 {
            r.arr::<32>()?;
        }
    }
    for _ in 0..r.count_of(32)? {
        r.arr::<32>()?;
    }
    if r.count()? != 0 {
        return None;
    }
    // Ladder
    r.u8()?;
    r.u64()?;
    r.u128()?;
    r.u64()?;
    // Notices
    for _ in 0..r.count_of(13)? {
        read_change(&mut r)?;
        r.u64()?;
    }
    // Notice-mutable params + last_beacon + vesting totals + schema_version
    r.u32()?;
    r.u32()?;
    r.u128()?;
    r.u32()?;
    r.u32()?;
    r.u64()?;
    r.u32()?;
    r.arr::<32>()?;
    r.u128()?;
    r.u128()?;
    r.u32()?;
    r.u32()
}

fn market_from(r: &mut Reader<'_>) -> Option<Market> {
    let (height, time_ms, epoch, day) = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
    let (genesis, mined, treasury_credit, burned) = (r.u128()?, r.u128()?, r.u128()?, r.u128()?);
    let (embers, embers_destroyed, unchecked, owed) = (r.u128()?, r.u128()?, r.u128()?, r.u128()?);
    // The rule-bound accounts, one balance each.
    for _ in 0..RULE_ACCOUNTS {
        r.u128()?;
    }
    // Mining: the next epoch, the fleet's daily figures (`fleet_low_days`, `shares_today`,
    // `fleet_shares_today`, `fleet_stopped`), the landed minutes, what is pending.
    r.u64()?;
    r.u32()?;
    r.u64()?;
    r.u64()?;
    r.bool()?;
    for _ in 0..r.count_of(16)? {
        r.u64()?;
        r.u64()?;
    }
    r.u128()?;
    // What has opened.
    r.bool()?;
    r.u64()?;
    let staking_open = r.bool()?;
    // The day's budgets, the next table, the suspended games.
    r.u32()?;
    r.u32()?;
    r.u128()?;
    r.u128()?;
    r.u64()?;
    for _ in 0..r.count_of(4)? {
        r.u32()?;
    }
    Some(Market {
        height,
        time_ms,
        epoch,
        day,
        genesis,
        mined,
        treasury_credit,
        burned,
        embers,
        embers_destroyed,
        unchecked,
        owed,
        staking_open,
        pool_embers: r.u128()?,
        pool_mine: r.u128()?,
        bank_embers: r.u128()?,
        bank_mine: r.u128()?,
        bank_busy: r.bool()?,
        bank_traded_epoch: r.u64()?,
        incentives: r.u128()?,
    })
}

/// How many rule-bound accounts the globals leaf carries a balance for (`State::rule`).
const RULE_ACCOUNTS: usize = 17;

/// A stake's leaf.
pub fn stake(s: &Stake) -> Vec<u8> {
    let Stake {
        staked,
        leaving,
        leave_day,
        months,
        lock_end_day,
    } = *s;
    let mut w = Writer::default();
    w.u128(staked);
    w.u128(leaving);
    w.u64(leave_day);
    w.u8(months);
    w.u64(lock_end_day);
    w.0
}

/// A held buy-in's leaf.
pub fn hold(h: &Hold) -> Vec<u8> {
    let Hold {
        payee: whose,
        amount,
        bound,
    } = h;
    let mut w = Writer::default();
    payee(&mut w, whose);
    for v in [amount, bound] {
        w.u128(*v);
    }
    w.0
}

/// An account's mining shares of an hour not yet final: a leaf of `State::shares`.
pub fn share(s: &Share) -> Vec<u8> {
    let Share {
        minutes,
        landed,
        waiting,
        withheld,
        first,
        earliest,
    } = *s;
    let mut w = Writer::default();
    w.u8(minutes);
    for v in [landed, waiting, withheld, first, earliest] {
        w.u128(v);
    }
    w.0
}

/// Mining shares from their leaf.
pub fn read_share(leaf: &[u8]) -> Option<Share> {
    let mut r = Reader::new(leaf);
    let share = Share {
        minutes: r.u8()?,
        landed: r.u128()?,
        waiting: r.u128()?,
        withheld: r.u128()?,
        first: r.u128()?,
        earliest: r.u128()?,
    };
    r.done().then_some(share)
}

/// A seated table's leaf, as the kernel holds it: its pool and who is paid.
pub fn table(t: &Table) -> Vec<u8> {
    let Table {
        game,
        lobby: from,
        kind,
        refundable,
        buy_in,
        seats,
        pool,
        opened_ms,
    } = t;
    let mut w = Writer::default();
    w.u32(game.0);
    lobby(&mut w, from);
    w.u8(match kind {
        TableKind::Lowest => 0,
        TableKind::Batched => 1,
        TableKind::Room => 2,
    });
    w.u8(*refundable as u8);
    w.u128(*buy_in);
    w.count(seats.len());
    for seat in seats {
        let Seat {
            key,
            payee: whose,
            bound,
        } = seat;
        w.fixed(&key.0);
        payee(&mut w, whose);
        w.u128(*bound);
    }
    w.u128(*pool);
    w.u64(*opened_ms);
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

fn change(w: &mut Writer, c: &Change) {
    match c {
        Change::FirstGrantsADay(n) => {
            w.u8(0);
            w.u32(*n);
        }
        Change::DailyLightsADay(n) => {
            w.u8(1);
            w.u32(*n);
        }
        Change::BotsDailyBudget(amount) => {
            w.u8(2);
            w.u128(*amount);
        }
        Change::RakeSplit {
            places_bps,
            stakers_bps,
        } => {
            w.u8(3);
            w.u32(*places_bps);
            w.u32(*stakers_bps);
        }
        Change::CreditKeepPpb(ppb) => {
            w.u8(4);
            w.u64(*ppb);
        }
        Change::BoostExtraBps(bps) => {
            w.u8(5);
            w.u32(*bps);
        }
        Change::RulesUpgrade {
            rules_version,
            height,
        } => {
            w.u8(6);
            w.u32(*rules_version);
            w.u64(*height);
        }
    }
}

/// A change of a parameter that a notice can make (GDD 10.6), as bytes.
pub fn write_change(w: &mut Writer, c: &Change) {
    change(w, c);
}

/// A change of a parameter from its bytes.
pub fn read_change(r: &mut Reader<'_>) -> Option<Change> {
    Some(match r.u8()? {
        0 => Change::FirstGrantsADay(r.u32()?),
        1 => Change::DailyLightsADay(r.u32()?),
        2 => Change::BotsDailyBudget(r.u128()?),
        3 => Change::RakeSplit {
            places_bps: r.u32()?,
            stakers_bps: r.u32()?,
        },
        4 => Change::CreditKeepPpb(r.u64()?),
        5 => Change::BoostExtraBps(r.u32()?),
        6 => Change::RulesUpgrade {
            rules_version: r.u32()?,
            height: r.u64()?,
        },
        _ => return None,
    })
}

/// Everything in the kernel's state that is not kept by key: the clock, the supply, the
/// rule-bound accounts, mining's place, the latches, the pool, the bank, the day's sums, the
/// places, the ladder, the notices, and the parameters a notice can change, which are state
/// (GDD 10.6). Every field of the state is named here: one the kernel gains does not compile
/// until it is written or said to be under another leaf. The two indexes of waiting swaps and
/// the index of young accounts are left out: each is a function of a collection that has leaves
/// of its own. The block's batch is empty between blocks.
pub fn globals(s: &State) -> Vec<u8> {
    let State {
        params,
        height,
        time_ms,
        epoch,
        day,
        supply,
        accounts: _,
        custody: _,
        custody_beneficiaries,
        shares: _,
        rule,
        mining,
        opened,
        budgets,
        holds: _,
        tables: _,
        next_table,
        suspended,
        sessions: _,
        stakes: _,
        pool,
        bank,
        incentives,
        revenue,
        waiting: _,
        waiting_sell_embers: _,
        waiting_sell_mine: _,
        batch,
        ending,
        places,
        barred,
        ladder,
        notices,
        born: _,
        keys: _,
        // The forward and the rewards are a leaf of their own ([`forward`]), and positions and
        // settled contracts are leaves by key.
        forward: _,
        positions: _,
        settled: _,
        fwd_queue: _,
        fwd_obligations: _,
        rewards: _,
        // The house and each of its collections are leaves of their own (`house_bank`,
        // `house_round`, `house_queued`, `house_exposure`, `edge_account`, `house_pending`,
        // `house_close`).
        house: _,
        house_rounds: _,
        house_shared: _,
        house_queue: _,
        house_tables: _,
        house_edge: _,
        house_pending: _,
        house_closes: _,
        // The pools, the casino days and the Hearth are leaves of their own (`jackpot_pool`,
        // `day_tally`, `hearth`).
        house_pools: _,
        house_days: _,
        hearth: _,
        // Every `biz_*` collection is a leaf of its own (`biz_pool`, `biz_obligation`, ...).
        biz_pools: _,
        biz_obligations: _,
        biz_queue: _,
        biz_claims: _,
        biz_accounts: _,
        biz_pending: _,
        biz_closes: _,
        biz_products: _,
        biz_exposure: _,
        biz_payables: _,
        biz_receipts: _,
        biz_windows: _,
        perp_markets: _,
        perp_positions: _,
        perp_open: _,
        biz_matches: _,
        // Curated ART releases, tokens, on-chain scripts, and dependencies are leaves of their own
        // (`ka\x01`, `ka\x02`, `ka\x04..=\x07`); the three in-block clearing batches are always empty between blocks.
        meme_markets: _,
        meme_holders: _,
        art_releases: _,
        art_tokens: _,
        art_release_scripts: _,
        art_release_script_chunks: _,
        art_dependencies: _,
        art_dep_chunks: _,
        art_mint_batch,
        art_burn_batch,
        art_buy_batch,
        art_unrevealed: _,
        // Every `spot_*` collection is a leaf of its own (`spot_pool`, `amount_leaf`, `spot_limit`),
        // and `spot_batch` is transient within a block.
        spot_pools: _,
        spot_lp: _,
        spot_lp_rewards: _,
        spot_lp_maturities: _,
        spot_limits: _,
        spot_batch,
        // The rule-bound MM guard is a leaf of its own (`mm_guard`, key `kG`), and vote-escrow
        // pools, locks, deltas, and snapshots live under `kV\x01..=\x04`.
        mm_guard: _,
        ve_pools: _,
        ve_locks: _,
        ve_epoch_deltas: _,
        ve_epoch_snapshots: _,
        // Shared protocol quoting vault, HIP-2 ladders, D-495 fee splits, maker scores, NDF guard,
        // and ODDS v1 order book each have dedicated leaves (`kVg..kVn`, `kDm..kDs`).
        quoting_vault: _,
        vault_markets: _,
        fee_splits: _,
        spot_ladders: _,
        spot_quotes: _,
        maker_scores: _,
        ndf_guard: _,
        odds_markets: _,
        odds_orders: _,
        odds_positions: _,
        odds_seasons: _,
        drop_graduations: _,
        grad_commits: _,
        meme_auctions: _,
        meme_tickers: _,
        meme_ticker_holders: _,
        meme_ticker_batch: _,
        meme_trailing_clearing_price,
        meme_last_settled_ms,
        last_beacon,
        investors_vested_total,
        team_vested_total,
        rules_version,
        schema_version,
        pending_upgrade,
        external_balances: _,
        bridge: _,
        validator_bonds: _,
        oracle_feeds: _,
        stake_expiries: _,
        house_day_active: _,
        house_pending_accounts: _,
        biz_pending_accounts: _,
        biz_receipt_expiries: _,
        spot_limit_index: _,
        art_burn_bitmap: _,
        storage_deposits: _,
        loss_claim: _,
        loss_claim_nullifiers: _,
        season1_points: _,
        season1_points_nullifiers: _,
        meme_batch: _,
    } = s;
    let mut w = Writer::default();
    w.u64(*height);
    w.u64(*time_ms);
    w.u64(*epoch);
    w.u64(*day);
    let mine_kernel::state::Supply {
        genesis,
        mined,
        treasury_credit,
        unchecked,
        owed,
        burned,
        embers,
        embers_destroyed,
    } = *supply;
    for v in [
        genesis,
        mined,
        treasury_credit,
        burned,
        embers,
        embers_destroyed,
        unchecked,
        owed,
    ] {
        w.u128(v);
    }
    // `read_market` steps over these by their number: a rule-bound account more is caught here.
    let _: &[u128; RULE_ACCOUNTS] = rule;
    for v in rule {
        w.u128(*v);
    }
    let mine_kernel::state::Mining {
        next_epoch,
        landed,
        pending,
        fleet_low_days,
        shares_today,
        fleet_shares_today,
        fleet_stopped,
    } = mining;
    w.u64(*next_epoch);
    w.u32(*fleet_low_days);
    w.u64(*shares_today);
    w.u64(*fleet_shares_today);
    w.bool(*fleet_stopped);
    w.count(landed.len());
    for (epoch, minutes) in landed {
        w.u64(*epoch);
        w.u64(*minutes);
    }
    w.u128(*pending);
    w.bool(opened.faucet);
    w.u64(opened.tables_day);
    w.bool(opened.staking);
    w.u32(budgets.first_grants);
    w.u32(budgets.lights);
    w.u128(budgets.bots_spent);
    w.u128(budgets.bots_back);
    w.u64(*next_table);
    w.count(suspended.len());
    for GameId(g) in suspended {
        w.u32(*g);
    }
    w.u128(pool.embers);
    w.u128(pool.mine);
    w.u128(bank.embers);
    w.u128(bank.mine);
    w.bool(bank.busy);
    w.u64(bank.traded_epoch);
    w.u128(*incentives);
    let mine_kernel::state::Revenue {
        mine_today,
        embers_today,
        mine_closed,
        embers_closed,
        price_mine_today,
        price_embers_today,
        price_mine_closed,
        price_embers_closed,
        played_today: _,
        played_closed: _,
        pending: day_waits,
        pay_epoch,
    } = revenue;
    for v in [
        mine_today,
        embers_today,
        mine_closed,
        embers_closed,
        price_mine_today,
        price_embers_today,
        price_mine_closed,
        price_embers_closed,
    ] {
        w.u128(*v);
    }
    w.bool(*day_waits);
    w.u64(*pay_epoch);
    w.u64(ending.announced);
    w.bool(ending.done);
    w.u64(ending.crossing_day);
    w.count(places.len());
    for place in places {
        match place {
            PlaceHolder::Empty => w.u8(0),
            PlaceHolder::Project => w.u8(1),
            PlaceHolder::Outsider(a) => {
                w.u8(2);
                w.fixed(&a.0);
            }
        }
    }
    w.count(barred.len());
    for a in barred {
        w.fixed(&a.0);
    }
    w.count(
        batch.len()
            + art_mint_batch.len()
            + art_burn_batch.len()
            + art_buy_batch.len()
            + spot_batch.len(),
    );
    let mine_kernel::state::Ladder {
        moves,
        since_day,
        share_sum,
        minutes,
    } = *ladder;
    w.u8(moves);
    w.u64(since_day);
    w.u128(share_sum);
    w.u64(minutes);
    w.count(notices.len());
    for Notice { change: c, epoch } in notices {
        change(&mut w, c);
        w.u64(*epoch);
    }
    // The parameters a notice can change. Everything else in `params` is fixed for the chain's
    // life and is in the rules hash, not in the state.
    w.u32(params.first_grants_a_day);
    w.u32(params.daily_lights_a_day);
    w.u128(params.bots_daily_budget);
    w.u32(params.rake_places_bps);
    w.u32(params.rake_stakers_bps);
    w.u64(params.credit_keep_ppb);
    w.u32(params.boost_extra_bps);
    w.fixed(last_beacon);
    w.u128(*investors_vested_total);
    w.u128(*team_vested_total);
    // The versions sit at the tail, so that every prefix reader (the market, the ladder, the
    // indexer) reads today's leaves and these alike (`docs/build/UPGRADES.md` section 4).
    w.u32(*schema_version);
    w.u32(*rules_version);
    match pending_upgrade {
        None => w.u8(0),
        Some(u) => {
            w.u8(if u.not_before_ms == 0 { 1 } else { 2 });
            w.u32(u.rules_version);
            w.u64(u.height);
            if u.not_before_ms != 0 {
                w.u64(u.not_before_ms);
            }
        }
    }
    if custody_beneficiaries.iter().any(Option::is_some)
        || *meme_trailing_clearing_price != 0
        || *meme_last_settled_ms != 0
    {
        for id in custody_beneficiaries {
            opt_account(&mut w, id);
        }
        if *meme_trailing_clearing_price != 0 || *meme_last_settled_ms != 0 {
            w.u128(*meme_trailing_clearing_price);
            if *meme_last_settled_ms != 0 {
                w.u64(*meme_last_settled_ms);
            }
        }
    }
    w.0
}

fn read_payee(r: &mut Reader<'_>) -> Option<Payee> {
    Some(match r.u8()? {
        0 => Payee::Account(AccountId(r.arr()?)),
        1 => Payee::Bots,
        2 => Payee::Session(AccountId(r.arr()?)),
        3 => Payee::Mandate(AccountId(r.arr()?)),
        _ => return None,
    })
}

/// An account from its leaf.
pub fn read_account(leaf: &[u8]) -> Option<Account> {
    let mut r = Reader::new(leaf);
    let account = Account {
        nonce: r.u64()?,
        mine: r.u128()?,
        bound: r.u128()?,
        embers: r.u128()?,
        credits: r.u128()?,
        inviter: read_opt_account(&mut r)?,
        born_day: r.u64()?,
        granted: r.bool()?,
        light_day: r.u64()?,
        instructions: read_instructions(&mut r)?,
        lane: LaneUse {
            general_epoch: r.u64()?,
            general: r.u32()?,
            enter_minute: r.u64()?,
            enters: r.u32()?,
            leave_window: r.u64()?,
            leaves: r.u32()?,
            received_epoch: r.u64()?,
            received: r.u128()?,
        },
        fresh: r.u128()?,
        in_play: r.u128()?,
        checked: r.u128()?,
        debt: r.u128()?,
        open_shares: r.u32()?,
        play_week: r.u64()?,
        play_weeks: r.u8()?,
        week_heats: r.u32()?,
        rake_paid: r.u128()?,
        newcomer_drawn: r.u128()?,
        active_day: r.u64()?,
        lost_to_pool: r.u128()?,
        won_from_pool: r.u128()?,
        repaid: r.u128()?,
        credits_day: if r.done() { 0 } else { r.u64()? },
        mining_days_mask: if r.done() { 0 } else { r.u32()? },
        mining_last_day: if r.done() { 0 } else { r.u64()? },
        faucet_refills_total: if r.done() { 0 } else { r.u128()? },
        verified_losses: if r.done() { 0 } else { r.u128()? },
        checked_mining_epochs: if r.done() { 0 } else { r.u64()? },
        mining_allowance: if r.done() { 0 } else { r.u128()? },
        mining_allowance_min: if r.done() { 0 } else { r.u64()? },
    };
    r.done().then_some(account)
}

/// A stake from its leaf.
pub fn read_stake(leaf: &[u8]) -> Option<Stake> {
    let mut r = Reader::new(leaf);
    let stake = Stake {
        staked: r.u128()?,
        leaving: r.u128()?,
        leave_day: r.u64()?,
        months: r.u8()?,
        lock_end_day: r.u64()?,
    };
    r.done().then_some(stake)
}

/// A held buy-in from its leaf.
pub fn read_hold(leaf: &[u8]) -> Option<Hold> {
    let mut r = Reader::new(leaf);
    let hold = Hold {
        payee: read_payee(&mut r)?,
        amount: r.u128()?,
        bound: r.u128()?,
    };
    r.done().then_some(hold)
}

/// A seated table, as the kernel holds it, from its leaf.
pub fn read_table(leaf: &[u8]) -> Option<Table> {
    let mut r = Reader::new(leaf);
    let game = GameId(r.u32()?);
    let lobby = read_lobby(&mut r)?;
    let kind = match r.u8()? {
        0 => TableKind::Lowest,
        1 => TableKind::Batched,
        2 => TableKind::Room,
        _ => return None,
    };
    let refundable = match r.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let buy_in = r.u128()?;
    let mut seats = Vec::new();
    for _ in 0..r.count_of(32 + 1 + 16)? {
        seats.push(Seat {
            key: AccountId(r.arr()?),
            payee: read_payee(&mut r)?,
            bound: r.u128()?,
        });
    }
    let table = Table {
        game,
        lobby,
        kind,
        refundable,
        buy_in,
        seats,
        pool: r.u128()?,
        opened_ms: r.u64()?,
    };
    r.done().then_some(table)
}

/// A delegation from its leaf.
pub fn read_session(leaf: &[u8]) -> Option<Session> {
    let mut r = Reader::new(leaf);
    let session = Session {
        owner: AccountId(r.arr()?),
        escrow: r.u128()?,
        funded: r.u128()?,
        expires_epoch: r.u64()?,
        agent_bps: r.u16()?,
        open: r.u32()?,
    };
    r.done().then_some(session)
}

/// A waiting swap from its leaf.
pub fn read_waiting(leaf: &[u8]) -> Option<Waiting> {
    let mut r = Reader::new(leaf);
    let waiting = Waiting {
        sell: read_asset(&mut r)?,
        amount: r.u128()?,
        min_out: r.u128()?,
        then_stake: r.bool()?,
        price_key: r.u128()?,
    };
    r.done().then_some(waiting)
}

/// Read [`globals`]' leaf back into a state. False if the bytes are not such a leaf; the state
/// may then be half written and is to be dropped.
pub fn read_globals(s: &mut State, leaf: &[u8]) -> bool {
    fn go(s: &mut State, r: &mut Reader<'_>) -> Option<()> {
        s.height = r.u64()?;
        s.time_ms = r.u64()?;
        s.epoch = r.u64()?;
        s.day = r.u64()?;
        s.supply.genesis = r.u128()?;
        s.supply.mined = r.u128()?;
        s.supply.treasury_credit = r.u128()?;
        s.supply.burned = r.u128()?;
        s.supply.embers = r.u128()?;
        s.supply.embers_destroyed = r.u128()?;
        s.supply.unchecked = r.u128()?;
        s.supply.owed = r.u128()?;
        for v in &mut s.rule {
            *v = r.u128()?;
        }
        s.mining.next_epoch = r.u64()?;
        s.mining.fleet_low_days = r.u32()?;
        s.mining.shares_today = r.u64()?;
        s.mining.fleet_shares_today = r.u64()?;
        s.mining.fleet_stopped = r.bool()?;
        s.mining.landed.clear();
        for _ in 0..r.count_of(16)? {
            s.mining.landed.push((r.u64()?, r.u64()?));
        }
        s.mining.pending = r.u128()?;
        s.opened.faucet = r.bool()?;
        s.opened.tables_day = r.u64()?;
        s.opened.staking = r.bool()?;
        s.budgets.first_grants = r.u32()?;
        s.budgets.lights = r.u32()?;
        s.budgets.bots_spent = r.u128()?;
        s.budgets.bots_back = r.u128()?;
        s.next_table = r.u64()?;
        s.suspended = mine_kernel::store::Set::new();
        for _ in 0..r.count_of(4)? {
            s.suspended.insert(GameId(r.u32()?));
        }
        s.pool.embers = r.u128()?;
        s.pool.mine = r.u128()?;
        s.bank.embers = r.u128()?;
        s.bank.mine = r.u128()?;
        s.bank.busy = r.bool()?;
        s.bank.traded_epoch = r.u64()?;
        s.incentives = r.u128()?;
        let v = &mut s.revenue;
        v.mine_today = r.u128()?;
        v.embers_today = r.u128()?;
        v.mine_closed = r.u128()?;
        v.embers_closed = r.u128()?;
        v.price_mine_today = r.u128()?;
        v.price_embers_today = r.u128()?;
        v.price_mine_closed = r.u128()?;
        v.price_embers_closed = r.u128()?;
        v.pending = r.bool()?;
        v.pay_epoch = r.u64()?;
        s.ending.announced = r.u64()?;
        s.ending.done = r.bool()?;
        s.ending.crossing_day = r.u64()?;
        s.places.clear();
        for _ in 0..r.count_of(1)? {
            s.places.push(match r.u8()? {
                0 => PlaceHolder::Empty,
                1 => PlaceHolder::Project,
                2 => PlaceHolder::Outsider(AccountId(r.arr()?)),
                _ => return None,
            });
        }
        s.barred = mine_kernel::store::Set::new();
        for _ in 0..r.count_of(32)? {
            s.barred.insert(AccountId(r.arr()?));
        }
        // The block's batch is empty between blocks, and a snapshot is taken between blocks.
        if r.count()? != 0 {
            return None;
        }
        s.ladder = mine_kernel::state::Ladder {
            moves: r.u8()?,
            since_day: r.u64()?,
            share_sum: r.u128()?,
            minutes: r.u64()?,
        };
        s.notices.clear();
        for _ in 0..r.count_of(13)? {
            s.notices.push(Notice {
                change: read_change(r)?,
                epoch: r.u64()?,
            });
        }
        s.params.first_grants_a_day = r.u32()?;
        s.params.daily_lights_a_day = r.u32()?;
        s.params.bots_daily_budget = r.u128()?;
        s.params.rake_places_bps = r.u32()?;
        s.params.rake_stakers_bps = r.u32()?;
        s.params.credit_keep_ppb = r.u64()?;
        s.params.boost_extra_bps = r.u32()?;
        s.last_beacon = r.arr()?;
        s.investors_vested_total = r.u128()?;
        s.team_vested_total = r.u128()?;
        s.schema_version = r.u32()?;
        s.rules_version = r.u32()?;
        s.pending_upgrade = match r.u8()? {
            0 => None,
            tag @ (1 | 2) => {
                let rules_version = r.u32()?;
                let height = r.u64()?;
                let not_before_ms = if tag == 2 {
                    let ms = r.u64()?;
                    if ms == 0 {
                        return None;
                    }
                    ms
                } else {
                    0
                };
                Some(mine_kernel::PendingUpgrade {
                    rules_version,
                    height,
                    not_before_ms,
                })
            }
            _ => return None,
        };
        s.meme_trailing_clearing_price = 0;
        s.meme_last_settled_ms = 0;
        if !r.done() {
            s.custody_beneficiaries = [
                read_opt_account(r)?,
                read_opt_account(r)?,
                read_opt_account(r)?,
            ];
            if !r.done() {
                s.meme_trailing_clearing_price = r.u128()?;
                if !r.done() {
                    s.meme_last_settled_ms = r.u64()?;
                    if s.meme_last_settled_ms == 0 {
                        return None;
                    }
                } else if s.meme_trailing_clearing_price == 0 {
                    return None;
                }
            } else if s.custody_beneficiaries.iter().all(Option::is_none) {
                return None;
            }
        }
        r.done().then_some(())
    }
    go(s, &mut Reader::new(leaf)).is_some()
}

/// The house's leaf (`docs/build/HOUSE-API.md`, "Leaves"): cash, retained, allocation, won,
/// paid, queue debt (16 bytes each), queue head and tail (8 each), open profit (16), the next
/// round (8), the day's won and lost (16 each), the last day closed plus one (8), eligible and
/// issued EDGE (16 each), the index, its carry, committed and claimed (16 each), and the games
/// switched on (4).
pub fn house_bank(b: &mine_kernel::HouseBank) -> Vec<u8> {
    let mut w = Writer::default();
    for v in [
        b.cash,
        b.retained,
        b.allocation,
        b.won,
        b.paid,
        b.queue_debt,
    ] {
        w.u128(v);
    }
    w.u64(b.queue_head);
    w.u64(b.queue_tail);
    w.u128(b.open_profit);
    w.u64(b.next_round);
    w.u128(b.day_won);
    w.u128(b.day_lost);
    w.u64(b.closed);
    for v in [b.supply, b.issued, b.index, b.carry, b.committed, b.claimed] {
        w.u128(v);
    }
    w.u32(b.games);
    w.u64(b.hour);
    w.u128(b.hour_profit);
    w.u8(b.status.as_u8());
    w.u128(b.burned);
    w.u128(b.routed);
    w.u64(b.solvent_streak_days);
    w.u64(b.activated_through_day);
    w.u128(b.side_bucket);
    match b.insolvent_since_ms {
        None => w.u8(0),
        Some(ts) => {
            w.u8(1);
            w.u64(ts);
        }
    }
    w.u128(b.fees_today);
    w.u128(b.trailing_daily_fees);
    w.u128(b.ema7_daily_gross_wins);
    w.u128(b.ema30_daily_gross_wins);
    w.u128(b.ratcheted_lp_target);
    w.0
}

/// The house from its leaf.
pub fn read_house_bank(bytes: &[u8]) -> Option<mine_kernel::HouseBank> {
    let mut r = Reader::new(bytes);
    let b = mine_kernel::HouseBank {
        cash: r.u128()?,
        retained: r.u128()?,
        allocation: r.u128()?,
        won: r.u128()?,
        paid: r.u128()?,
        queue_debt: r.u128()?,
        queue_head: r.u64()?,
        queue_tail: r.u64()?,
        open_profit: r.u128()?,
        next_round: r.u64()?,
        day_won: r.u128()?,
        day_lost: r.u128()?,
        closed: r.u64()?,
        supply: r.u128()?,
        issued: r.u128()?,
        index: r.u128()?,
        carry: r.u128()?,
        committed: r.u128()?,
        claimed: r.u128()?,
        games: r.u32()?,
        hour: r.u64()?,
        hour_profit: r.u128()?,
        status: VaultStatus::from_u8(r.u8()?)?,
        burned: if r.done() { 0 } else { r.u128()? },
        routed: if r.done() { 0 } else { r.u128()? },
        solvent_streak_days: if r.done() { 0 } else { r.u64()? },
        activated_through_day: if r.done() { 0 } else { r.u64()? },
        side_bucket: if r.done() { 0 } else { r.u128()? },
        insolvent_since_ms: if r.done() {
            None
        } else {
            match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            }
        },
        fees_today: if r.done() { 0 } else { r.u128()? },
        trailing_daily_fees: if r.done() { 0 } else { r.u128()? },
        ema7_daily_gross_wins: if r.done() { 0 } else { r.u128()? },
        ema30_daily_gross_wins: if r.done() { 0 } else { r.u128()? },
        ratcheted_lp_target: if r.done() { 0 } else { r.u128()? },
    };
    r.done().then_some(b)
}

/// An open book's money, as the kernel holds it: the account, the game, the stake, the most it
/// may grow to, the frozen maximum profit, C whole and its remainder, the time it opened, whether
/// an outcome of it exists (1 byte), its shared round (1 byte, then 8 if any), whether it holds a
/// long shot (1 byte), and its jackpot feed (16).
pub fn house_round(x: &mine_kernel::HouseRound) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&x.account.0);
    w.u32(x.game.0);
    w.u128(x.stake);
    w.u128(x.most_stake);
    w.u128(x.max_profit);
    w.u128(x.cost);
    w.u128(x.cost_frac);
    w.u64(x.opened_ms);
    w.bool(x.decided);
    match x.shared {
        None => w.u8(0),
        Some(id) => {
            w.u8(1);
            w.u64(id);
        }
    }
    w.bool(x.long);
    w.u128(x.feed);
    // The hand a book joined, last, only for one that did: every other leaf is as before.
    if let Some(h) = x.hand {
        w.u8(1);
        w.u64(h);
    }
    w.0
}

/// A count, then that many amounts of 16 bytes.
fn amounts(w: &mut Writer, list: &[u128]) {
    w.count(list.len());
    for x in list {
        w.u128(*x);
    }
}

/// What [`amounts`] wrote.
fn read_amounts(r: &mut Reader<'_>) -> Option<Vec<u128>> {
    let n = r.count_of(16)?;
    (0..n).map(|_| r.u128()).collect()
}

/// An open shared round's leaf: the game (4), its exposure (16), its open books (4), whether any
/// holds a long shot (1), what its settled books lost and won (16 each), all its books staked
/// (16), what they return on each outcome (a count, then 16 each), and how many of its books have
/// settled (4), and the latest joining hour (8) and its exposure growth (16).
pub fn house_shared(x: &mine_kernel::SharedRound) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(x.game.0);
    w.u128(x.exposure);
    w.u32(x.books);
    w.bool(x.long);
    w.u128(x.won);
    w.u128(x.lost);
    w.u128(x.staked);
    amounts(&mut w, &x.returns);
    w.u32(x.settled);
    w.u64(x.hour);
    w.u128(x.hour_profit);
    w.0
}

/// An open shared round from its leaf.
pub fn read_house_shared(bytes: &[u8]) -> Option<mine_kernel::SharedRound> {
    let mut r = Reader::new(bytes);
    let x = mine_kernel::SharedRound {
        game: mine_kernel::GameId(r.u32()?),
        exposure: r.u128()?,
        books: r.u32()?,
        long: r.bool()?,
        won: r.u128()?,
        lost: r.u128()?,
        staked: r.u128()?,
        returns: read_amounts(&mut r)?,
        settled: r.u32()?,
        hour: r.u64()?,
        hour_profit: r.u128()?,
    };
    r.done().then_some(x)
}

/// An open book's money from its leaf.
pub fn read_house_round(bytes: &[u8]) -> Option<mine_kernel::HouseRound> {
    let mut r = Reader::new(bytes);
    let x = mine_kernel::HouseRound {
        account: AccountId(r.arr()?),
        game: mine_kernel::GameId(r.u32()?),
        stake: r.u128()?,
        most_stake: r.u128()?,
        max_profit: r.u128()?,
        cost: r.u128()?,
        cost_frac: r.u128()?,
        opened_ms: r.u64()?,
        decided: r.bool()?,
        shared: match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return None,
        },
        long: r.bool()?,
        feed: r.u128()?,
        hand: if r.done() {
            None
        } else {
            match r.u8()? {
                1 => Some(r.u64()?),
                _ => return None,
            }
        },
    };
    r.done().then_some(x)
}

/// A waiting winner's leaf: the account, what is still owed, the book.
pub fn house_queued(q: &mine_kernel::Queued) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&q.account.0);
    w.u128(q.owed);
    w.u64(q.round);
    w.0
}

/// A waiting winner from its leaf.
pub fn read_house_queued(bytes: &[u8]) -> Option<mine_kernel::Queued> {
    let mut r = Reader::new(bytes);
    let q = mine_kernel::Queued {
        account: AccountId(r.arr()?),
        owed: r.u128()?,
        round: r.u64()?,
    };
    r.done().then_some(q)
}

/// A game's open exposure: open maximum profit (16), the hour (8), the hour's accepted maximum
/// profit (16).
pub fn house_exposure(x: &mine_kernel::Exposure) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(x.open);
    w.u64(x.hour);
    w.u128(x.hour_profit);
    w.0
}

/// A game's open exposure from its leaf.
pub fn read_house_exposure(bytes: &[u8]) -> Option<mine_kernel::Exposure> {
    let mut r = Reader::new(bytes);
    let x = mine_kernel::Exposure {
        open: r.u128()?,
        hour: r.u64()?,
        hour_profit: r.u128()?,
    };
    r.done().then_some(x)
}

/// An account's EDGE leaf: its pending units by day (a count, then the day and units of each),
/// eligible units, the credit's remainder, the checkpoint, MINE accrued and its remainder, and
/// MINE claimed. As stored: a read settles it to the last close with `mine_kernel::house::settled`.
pub fn edge_account(a: &mine_kernel::EdgeAccount) -> Vec<u8> {
    let mut w = Writer::default();
    w.count(a.pending.len());
    for (day, units) in &a.pending {
        w.u64(*day);
        w.u128(*units);
    }
    for v in [
        a.eligible,
        a.frac,
        a.checkpoint,
        a.accrued,
        a.accrued_frac,
        a.claimed,
    ] {
        w.u128(v);
    }
    w.u64(a.minted_day);
    w.u128(a.minted_today);
    w.0
}

/// An account's EDGE from its leaf.
pub fn read_edge_account(bytes: &[u8]) -> Option<mine_kernel::EdgeAccount> {
    let mut r = Reader::new(bytes);
    let mut pending = Vec::new();
    for _ in 0..r.count_of(24)? {
        pending.push((r.u64()?, r.u128()?));
    }
    let a = mine_kernel::EdgeAccount {
        pending,
        eligible: r.u128()?,
        frac: r.u128()?,
        checkpoint: r.u128()?,
        accrued: r.u128()?,
        accrued_frac: r.u128()?,
        claimed: r.u128()?,
        minted_day: if r.done() { 0 } else { r.u64()? },
        minted_today: if r.done() { 0 } else { r.u128()? },
    };
    r.done().then_some(a)
}

/// A 16-byte amount's leaf: EDGE pending by day, or the index after a day's close.
pub fn amount_leaf(v: u128) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

/// A 16-byte amount from its leaf.
pub fn read_amount_leaf(bytes: &[u8]) -> Option<u128> {
    Some(u128::from_be_bytes(bytes.try_into().ok()?))
}

fn write_terms(w: &mut Writer, t: &mine_kernel::PoolTerms) {
    w.u16(t.feed_bps);
    w.u16(t.reserve_bps);
    w.u128(t.ceiling);
    w.u128(t.start);
    match t.end {
        mine_kernel::PoolEnd::Draw => w.u8(0),
        mine_kernel::PoolEnd::Roll(g) => {
            w.u8(1);
            w.u32(g.0);
        }
    }
}

fn read_terms(r: &mut Reader) -> Option<mine_kernel::PoolTerms> {
    Some(mine_kernel::PoolTerms {
        feed_bps: r.u16()?,
        reserve_bps: r.u16()?,
        ceiling: r.u128()?,
        start: r.u128()?,
        end: match r.u8()? {
            0 => mine_kernel::PoolEnd::Draw,
            1 => mine_kernel::PoolEnd::Roll(mine_kernel::GameId(r.u32()?)),
            _ => return None,
        },
    })
}

/// A game's jackpot pool's leaf (`docs/build/HOUSE-API.md`, "Leaves"): its terms (feed bps (2),
/// reserve bps (2), ceiling (16), start (16), end (1: 0 draw, 1 roll and the game (4))), then
/// balance, reserve, fed, rolled in, won, ended (16 each), wins (8), and its last players: count
/// (4) and each account (32) and what it fed the pool on show (16).
pub fn jackpot_pool(p: &mine_kernel::JackpotPool) -> Vec<u8> {
    let mut w = Writer::default();
    write_terms(&mut w, &p.terms);
    w.u128(p.balance);
    w.u128(p.reserve);
    w.u128(p.fed);
    w.u128(p.rolled_in);
    w.u128(p.won);
    w.u128(p.ended);
    w.u64(p.wins);
    w.count(p.last.len());
    for (a, fed) in &p.last {
        w.fixed(&a.0);
        w.u128(*fed);
    }
    w.0
}

/// A jackpot pool from its leaf.
pub fn read_jackpot_pool(bytes: &[u8]) -> Option<mine_kernel::JackpotPool> {
    let mut r = Reader::new(bytes);
    let terms = read_terms(&mut r)?;
    let mut p = mine_kernel::JackpotPool {
        terms,
        balance: r.u128()?,
        reserve: r.u128()?,
        fed: r.u128()?,
        rolled_in: r.u128()?,
        won: r.u128()?,
        ended: r.u128()?,
        wins: r.u64()?,
        last: Vec::new(),
    };
    for _ in 0..r.count_of(48)? {
        p.last.push((AccountId(r.arr()?), r.u128()?));
    }
    r.done().then_some(p)
}

/// An account's casino day's leaf: the day (8), staked, returned, C and its remainder, taken
/// (16 each). A leaf of another day than the chain's counts as zero.
pub fn day_tally(t: &mine_kernel::DayTally) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(t.day);
    w.u128(t.staked);
    w.u128(t.returned);
    w.u128(t.cost);
    w.u128(t.cost_frac);
    w.u128(t.taken);
    w.0
}

/// A casino day from its leaf.
pub fn read_day_tally(bytes: &[u8]) -> Option<mine_kernel::DayTally> {
    let mut r = Reader::new(bytes);
    let t = mine_kernel::DayTally {
        day: r.u64()?,
        staked: r.u128()?,
        returned: r.u128()?,
        cost: r.u128()?,
        cost_frac: r.u128()?,
        taken: r.u128()?,
    };
    r.done().then_some(t)
}

/// The Hearth's leaf: balance, given, taken (16 each), gifts, takes (8 each), then the light
/// left for the closes: left, left_given, left_paid (16 each).
pub fn hearth(h: &mine_kernel::Hearth) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(h.balance);
    w.u128(h.given);
    w.u128(h.taken);
    w.u64(h.gifts);
    w.u64(h.takes);
    w.u128(h.left);
    w.u128(h.left_given);
    w.u128(h.left_paid);
    w.0
}

/// The Hearth from its leaf.
pub fn read_hearth(bytes: &[u8]) -> Option<mine_kernel::Hearth> {
    let mut r = Reader::new(bytes);
    let h = mine_kernel::Hearth {
        balance: r.u128()?,
        given: r.u128()?,
        taken: r.u128()?,
        gifts: r.u64()?,
        takes: r.u64()?,
        left: r.u128()?,
        left_given: r.u128()?,
        left_paid: r.u128()?,
    };
    r.done().then_some(h)
}

// ---- The business pools (docs/build/BUSINESS-POOL.md; `mine_kernel::biz`) ----

use mine_kernel::biz::{
    AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId, CustodyEntry, CustodyMap,
    DistributionRule, EligibilityRule, EmergencyRights, FeeLeg, FundedClaim, GatesEvidence,
    HolderAccount, IssuanceBasis, IssuanceCurve, IssuanceRule, IssuanceTiming, IssueRem, Lifecycle,
    MatchRake, Obligation, OwnershipAsset, PayeeRef, PoolAdmin, PoolAuthority, PoolCall,
    PoolLedger, PoolManifest, PoolQueued, PoolState, ProductEntry, ProductRegistry,
    RakeAttribution, RakeReport, Rate, Receipt, ReceiptKey, RegistryRule, RevenueSource,
    RiskPolicy, ShareRule, TierEdge,
};
use mine_kernel::{BusinessId, ProductId};

fn rate(w: &mut Writer, x: &Rate) {
    w.u128(x.num);
    w.u128(x.den);
}

fn read_rate(r: &mut Reader<'_>) -> Option<Rate> {
    Some(Rate {
        num: r.u128()?,
        den: r.u128()?,
    })
}

fn compartment(w: &mut Writer, c: CompartmentId) {
    w.u8(match c {
        CompartmentId::Vault => 0,
        CompartmentId::Payable => 1,
        CompartmentId::Claims => 2,
        CompartmentId::Distribution => 3,
        CompartmentId::Escrow => 4,
    });
}

fn read_compartment(r: &mut Reader<'_>) -> Option<CompartmentId> {
    Some(match r.u8()? {
        0 => CompartmentId::Vault,
        1 => CompartmentId::Payable,
        2 => CompartmentId::Claims,
        3 => CompartmentId::Distribution,
        4 => CompartmentId::Escrow,
        _ => return None,
    })
}

fn custody_entry(w: &mut Writer, e: &CustodyEntry) {
    compartment(w, e.compartment);
    asset(w, e.asset);
    match e.owner {
        None => w.u8(0),
        Some(id) => {
            w.u8(1);
            w.fixed(&id.0);
        }
    }
}

fn read_custody_entry(r: &mut Reader<'_>) -> Option<CustodyEntry> {
    Some(CustodyEntry {
        compartment: read_compartment(r)?,
        asset: read_asset(r)?,
        owner: match r.u8()? {
            0 => None,
            1 => Some(AccountId(r.arr()?)),
            _ => return None,
        },
    })
}

fn custody_map(w: &mut Writer, m: &CustodyMap) {
    w.count(m.entries.len());
    for e in &m.entries {
        custody_entry(w, e);
    }
}

fn read_custody_map(r: &mut Reader<'_>) -> Option<CustodyMap> {
    let mut entries = Vec::new();
    for _ in 0..r.count_of(4)? {
        entries.push(read_custody_entry(r)?);
    }
    Some(CustodyMap { entries })
}

fn revenue_source(w: &mut Writer, s: &RevenueSource) {
    match s {
        RevenueSource::ObligationFees { product } => {
            w.u8(0);
            w.u32(product.0);
        }
        RevenueSource::ObligationNet { product } => {
            w.u8(1);
            w.u32(product.0);
        }
        RevenueSource::TableRake { game } => {
            w.u8(2);
            w.u32(game.0);
        }
        RevenueSource::VenueFee { venue } => {
            w.u8(3);
            w.u32(*venue);
        }
        RevenueSource::Grant => w.u8(4),
    }
}

fn read_revenue_source(r: &mut Reader<'_>) -> Option<RevenueSource> {
    Some(match r.u8()? {
        0 => RevenueSource::ObligationFees {
            product: ProductId(r.u32()?),
        },
        1 => RevenueSource::ObligationNet {
            product: ProductId(r.u32()?),
        },
        2 => RevenueSource::TableRake {
            game: GameId(r.u32()?),
        },
        3 => RevenueSource::VenueFee { venue: r.u32()? },
        4 => RevenueSource::Grant,
        _ => return None,
    })
}

fn asset_kind(w: &mut Writer, k: AssetKind) {
    w.u8(match k {
        AssetKind::Voting => 0,
        AssetKind::EconomicOnly => 1,
        AssetKind::RevenueRights => 2,
    });
}

fn read_asset_kind(r: &mut Reader<'_>) -> Option<AssetKind> {
    Some(match r.u8()? {
        0 => AssetKind::Voting,
        1 => AssetKind::EconomicOnly,
        2 => AssetKind::RevenueRights,
        _ => return None,
    })
}

fn ownership_asset(w: &mut Writer, a: OwnershipAsset) {
    asset_kind(w, a.kind);
    w.bool(a.transferable);
}

fn read_ownership_asset(r: &mut Reader<'_>) -> Option<OwnershipAsset> {
    Some(OwnershipAsset {
        kind: read_asset_kind(r)?,
        transferable: r.bool()?,
    })
}

fn attribution_format(w: &mut Writer, f: AttributionFormat) {
    w.u8(match f {
        AttributionFormat::Entry => 0,
        AttributionFormat::PotWeighted => 1,
        AttributionFormat::Settlement => 2,
    });
}

fn read_attribution_format(r: &mut Reader<'_>) -> Option<AttributionFormat> {
    Some(match r.u8()? {
        0 => AttributionFormat::Entry,
        1 => AttributionFormat::PotWeighted,
        2 => AttributionFormat::Settlement,
        _ => return None,
    })
}

fn issuance_rule(w: &mut Writer, rule: &IssuanceRule) {
    w.u8(match rule.timing {
        IssuanceTiming::AtAccept => 0,
        IssuanceTiming::AtSettle => 1,
        IssuanceTiming::AtPeriodClose => 2,
    });
    w.u8(match rule.basis {
        IssuanceBasis::ExpectedCost => 0,
        IssuanceBasis::SettledLoss => 1,
        IssuanceBasis::AttributedRevenue => 2,
        IssuanceBasis::CumulativeCurve => 3,
    });
    rate(w, &rule.rate);
    match &rule.curve {
        None => w.u8(0),
        Some(c) => {
            w.u8(1);
            w.u128(c.r);
            w.u128(c.f);
            w.u128(c.s);
        }
    }
}

fn read_issuance_rule(r: &mut Reader<'_>) -> Option<IssuanceRule> {
    Some(IssuanceRule {
        timing: match r.u8()? {
            0 => IssuanceTiming::AtAccept,
            1 => IssuanceTiming::AtSettle,
            2 => IssuanceTiming::AtPeriodClose,
            _ => return None,
        },
        basis: match r.u8()? {
            0 => IssuanceBasis::ExpectedCost,
            1 => IssuanceBasis::SettledLoss,
            2 => IssuanceBasis::AttributedRevenue,
            3 => IssuanceBasis::CumulativeCurve,
            _ => return None,
        },
        rate: read_rate(r)?,
        curve: match r.u8()? {
            0 => None,
            1 => Some(IssuanceCurve {
                r: r.u128()?,
                f: r.u128()?,
                s: r.u128()?,
            }),
            _ => return None,
        },
    })
}

fn share_rule(w: &mut Writer, rule: &ShareRule) {
    match rule {
        ShareRule::Flat(x) => {
            w.u8(0);
            rate(w, x);
        }
        ShareRule::Tiered(edges) => {
            w.u8(1);
            w.count(edges.len());
            for e in edges {
                w.u128(e.from);
                rate(w, &e.rate);
            }
        }
    }
}

fn read_share_rule(r: &mut Reader<'_>) -> Option<ShareRule> {
    Some(match r.u8()? {
        0 => ShareRule::Flat(read_rate(r)?),
        1 => {
            let mut edges = Vec::new();
            for _ in 0..r.count_of(48)? {
                edges.push(TierEdge {
                    from: r.u128()?,
                    rate: read_rate(r)?,
                });
            }
            ShareRule::Tiered(edges)
        }
        _ => return None,
    })
}

fn distribution_rule(w: &mut Writer, rule: &DistributionRule) {
    w.u128(rule.floor);
    share_rule(w, &rule.share);
    match rule.cadence {
        Cadence::Daily => w.u8(0),
        Cadence::Epochs(n) => {
            w.u8(1);
            w.u64(n);
        }
        Cadence::Manual => w.u8(2),
    }
    w.u128(rule.min_sharing);
}

fn read_distribution_rule(r: &mut Reader<'_>) -> Option<DistributionRule> {
    Some(DistributionRule {
        floor: r.u128()?,
        share: read_share_rule(r)?,
        cadence: match r.u8()? {
            0 => Cadence::Daily,
            1 => Cadence::Epochs(r.u64()?),
            2 => Cadence::Manual,
            _ => return None,
        },
        min_sharing: r.u128()?,
    })
}

fn risk_policy(w: &mut Writer, p: &RiskPolicy) {
    w.u32(p.obligation_bps);
    w.u32(p.long_obligation_bps);
    w.u32(p.window_bps);
    w.u32(p.open_bps);
    w.u64(p.window_ms);
    w.u128(p.min_capacity);
}

fn read_risk_policy(r: &mut Reader<'_>) -> Option<RiskPolicy> {
    Some(RiskPolicy {
        obligation_bps: r.u32()?,
        long_obligation_bps: r.u32()?,
        window_bps: r.u32()?,
        open_bps: r.u32()?,
        window_ms: r.u64()?,
        min_capacity: r.u128()?,
    })
}

fn claim_style(w: &mut Writer, c: ClaimStyle) {
    w.u8(match c {
        ClaimStyle::AtSettle => 0,
        ClaimStyle::DeferredFunded => 1,
    });
}

fn read_claim_style(r: &mut Reader<'_>) -> Option<ClaimStyle> {
    Some(match r.u8()? {
        0 => ClaimStyle::AtSettle,
        1 => ClaimStyle::DeferredFunded,
        _ => return None,
    })
}

fn product_entry(w: &mut Writer, e: &ProductEntry) {
    w.u32(e.product.0);
    claim_style(w, e.claim_style);
    w.bool(e.open);
    w.fixed(&e.rules_hash);
    attribution_format(w, e.attribution);
}

fn read_product_entry(r: &mut Reader<'_>) -> Option<ProductEntry> {
    Some(ProductEntry {
        product: ProductId(r.u32()?),
        claim_style: read_claim_style(r)?,
        open: r.bool()?,
        rules_hash: r.arr()?,
        attribution: read_attribution_format(r)?,
    })
}

fn product_registry(w: &mut Writer, reg: &ProductRegistry) {
    match &reg.rule {
        RegistryRule::AuthorityOnly => w.u8(0),
        RegistryRule::Allowlist(listed) => {
            w.u8(1);
            w.count(listed.len());
            for p in listed {
                w.u32(p.0);
            }
        }
    }
    w.count(reg.products.len());
    for p in &reg.products {
        w.u32(p.0);
    }
}

fn read_product_registry(r: &mut Reader<'_>) -> Option<ProductRegistry> {
    let rule = match r.u8()? {
        0 => RegistryRule::AuthorityOnly,
        1 => {
            let mut listed = Vec::new();
            for _ in 0..r.count_of(4)? {
                listed.push(ProductId(r.u32()?));
            }
            RegistryRule::Allowlist(listed)
        }
        _ => return None,
    };
    let mut products = Vec::new();
    for _ in 0..r.count_of(4)? {
        products.push(ProductId(r.u32()?));
    }
    Some(ProductRegistry { rule, products })
}

fn pool_state(w: &mut Writer, s: PoolState) {
    w.u8(match s {
        PoolState::Proposed => 0,
        PoolState::Qualified => 1,
        PoolState::Active => 2,
        PoolState::AdmissionPaused => 3,
        PoolState::WindingDown => 4,
        PoolState::Retired => 5,
    });
}

fn read_pool_state(r: &mut Reader<'_>) -> Option<PoolState> {
    Some(match r.u8()? {
        0 => PoolState::Proposed,
        1 => PoolState::Qualified,
        2 => PoolState::Active,
        3 => PoolState::AdmissionPaused,
        4 => PoolState::WindingDown,
        5 => PoolState::Retired,
        _ => return None,
    })
}

fn gates_evidence(w: &mut Writer, g: &GatesEvidence) {
    w.fixed(&g.solvency);
    w.fixed(&g.product_risk);
    w.fixed(&g.authority);
}

fn read_gates_evidence(r: &mut Reader<'_>) -> Option<GatesEvidence> {
    Some(GatesEvidence {
        solvency: r.arr()?,
        product_risk: r.arr()?,
        authority: r.arr()?,
    })
}

fn biz_manifest(w: &mut Writer, m: &PoolManifest) {
    w.u32(m.business_id.0);
    w.u32(m.policy_version);
    w.u32(m.keep_versions);
    w.count(m.revenue_sources.len());
    for s in &m.revenue_sources {
        revenue_source(w, s);
    }
    custody_map(w, &m.custody_accounts);
    ownership_asset(w, m.ownership_asset);
    issuance_rule(w, &m.issuance_rule);
    w.u64(m.eligibility_rule.delay_closes);
    w.bool(m.eligibility_rule.staking_required);
    distribution_rule(w, &m.distribution_rule);
    risk_policy(w, &m.risk_policy);
    product_registry(w, &m.product_registry);
    pool_state(w, m.lifecycle.state);
    w.u64(m.lifecycle.proposed_ms);
    w.u64(m.lifecycle.qualified_ms);
    w.u64(m.lifecycle.activated_ms);
    authority(w, &m.authority.admin);
    w.fixed(&m.authority.funder.0);
    w.u64(m.authority.notice_epochs);
    w.bool(m.authority.emergency.may_pause_obligations);
    w.bool(m.authority.emergency.may_wind_down);
}

fn read_biz_manifest(r: &mut Reader<'_>) -> Option<PoolManifest> {
    Some(PoolManifest {
        business_id: BusinessId(r.u32()?),
        policy_version: r.u32()?,
        keep_versions: r.u32()?,
        revenue_sources: {
            let mut v = Vec::new();
            for _ in 0..r.count_of(9)? {
                v.push(read_revenue_source(r)?);
            }
            v
        },
        custody_accounts: read_custody_map(r)?,
        ownership_asset: read_ownership_asset(r)?,
        issuance_rule: read_issuance_rule(r)?,
        eligibility_rule: EligibilityRule {
            delay_closes: r.u64()?,
            staking_required: r.bool()?,
        },
        distribution_rule: read_distribution_rule(r)?,
        risk_policy: read_risk_policy(r)?,
        product_registry: read_product_registry(r)?,
        lifecycle: Lifecycle {
            state: read_pool_state(r)?,
            proposed_ms: r.u64()?,
            qualified_ms: r.u64()?,
            activated_ms: r.u64()?,
        },
        authority: PoolAuthority {
            admin: read_authority(r)?,
            funder: AccountId(r.arr()?),
            notice_epochs: r.u64()?,
            emergency: EmergencyRights {
                may_pause_obligations: r.bool()?,
                may_wind_down: r.bool()?,
            },
        },
    })
}

/// A pool's leaf: the manifest and the ledger (`State::biz_pools`).
pub fn biz_pool(p: &PoolLedger) -> Vec<u8> {
    let mut w = Writer::default();
    w.bytes(&{
        let mut m = Writer::default();
        biz_manifest(&mut m, &p.manifest);
        m.0
    });
    w.u128(p.escrow_open);
    w.u128(p.backing);
    w.u128(p.claims_unpaid);
    w.u128(p.committed);
    w.u128(p.claimed);
    w.u128(p.payables_unpaid);
    w.u128(p.allocation);
    w.u128(p.won);
    w.u128(p.paid);
    w.u128(p.payables_in);
    w.u128(p.issued);
    w.u128(p.supply);
    w.u128(p.index);
    w.u128(p.carry);
    w.u128(p.queue_debt);
    w.u64(p.queue_head);
    w.u64(p.queue_tail);
    w.u64(p.next_obligation);
    w.u64(p.next_claim);
    w.u128(p.exposure_open);
    w.u64(p.window);
    w.u128(p.window_used);
    w.u64(p.closed);
    w.u128(p.period_won);
    w.u128(p.period_lost);
    match &p.gates {
        None => w.u8(0),
        Some(g) => {
            w.u8(1);
            gates_evidence(&mut w, g);
        }
    }
    match &p.pending_amend {
        None => w.u8(0),
        Some((epoch, m)) => {
            w.u8(1);
            w.u64(*epoch);
            biz_manifest(&mut w, m);
        }
    }
    match p.wind_down_epoch {
        None => w.u8(0),
        Some(e) => {
            w.u8(1);
            w.u64(e);
        }
    }
    w.u128(p.burned);
    w.fixed(&p.receipts_commitment);
    w.fixed(&p.matches_commitment);
    w.u128(p.routed);
    w.u128(p.side_bucket);
    match p.insolvent_since_ms {
        None => w.u8(0),
        Some(ts) => {
            w.u8(1);
            w.u64(ts);
        }
    }
    w.count(p.escrowed_payables.len());
    for (payee, unlock_day, amount) in &p.escrowed_payables {
        payee_ref(&mut w, payee);
        w.u64(*unlock_day);
        w.u128(*amount);
    }
    w.count(p.art_burn_unlocks.len());
    for (artist, release, token, unlock_day) in &p.art_burn_unlocks {
        w.u32(*artist);
        w.u32(*release);
        w.u32(*token);
        w.u64(*unlock_day);
    }
    w.u128(p.fees_today);
    w.u128(p.trailing_daily_fees);
    w.u128(p.ema7_daily_gross_wins);
    w.u128(p.ema30_daily_gross_wins);
    w.u128(p.ratcheted_lp_target);
    w.u64(p.solvent_streak_days);
    w.u64(p.activated_through_period);
    w.0
}

/// The pool its leaf holds.
pub fn read_biz_pool(bytes: &[u8]) -> Option<PoolLedger> {
    let mut r = Reader::new(bytes);
    let mut mr = Reader::new(r.bytes()?);
    let manifest = read_biz_manifest(&mut mr)?;
    if !mr.done() {
        return None;
    }
    let p = PoolLedger {
        manifest,
        escrow_open: r.u128()?,
        backing: r.u128()?,
        claims_unpaid: r.u128()?,
        committed: r.u128()?,
        claimed: r.u128()?,
        payables_unpaid: r.u128()?,
        allocation: r.u128()?,
        won: r.u128()?,
        paid: r.u128()?,
        payables_in: r.u128()?,
        issued: r.u128()?,
        supply: r.u128()?,
        index: r.u128()?,
        carry: r.u128()?,
        queue_debt: r.u128()?,
        queue_head: r.u64()?,
        queue_tail: r.u64()?,
        next_obligation: r.u64()?,
        next_claim: r.u64()?,
        exposure_open: r.u128()?,
        window: r.u64()?,
        window_used: r.u128()?,
        closed: r.u64()?,
        period_won: r.u128()?,
        period_lost: r.u128()?,
        gates: match r.u8()? {
            0 => None,
            1 => Some(read_gates_evidence(&mut r)?),
            _ => return None,
        },
        pending_amend: match r.u8()? {
            0 => None,
            1 => Some((r.u64()?, read_biz_manifest(&mut r)?)),
            _ => return None,
        },
        wind_down_epoch: match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return None,
        },
        burned: if r.done() { 0 } else { r.u128()? },
        receipts_commitment: if r.done() { [0; 32] } else { r.arr()? },
        matches_commitment: if r.done() { [0; 32] } else { r.arr()? },
        routed: if r.done() { 0 } else { r.u128()? },
        side_bucket: if r.done() { 0 } else { r.u128()? },
        insolvent_since_ms: if r.done() {
            None
        } else {
            match r.u8()? {
                0 => None,
                1 => Some(r.u64()?),
                _ => return None,
            }
        },
        escrowed_payables: if r.done() {
            Vec::new()
        } else {
            let mut v = Vec::new();
            for _ in 0..r.count_of(57)? {
                let payee = PayeeRef {
                    kind: r.u8()?,
                    id: r.arr()?,
                };
                v.push((payee, r.u64()?, r.u128()?));
            }
            v
        },
        art_burn_unlocks: if r.done() {
            Vec::new()
        } else {
            let mut v = Vec::new();
            for _ in 0..r.count_of(20)? {
                v.push((r.u32()?, r.u32()?, r.u32()?, r.u64()?));
            }
            v
        },
        fees_today: if r.done() { 0 } else { r.u128()? },
        trailing_daily_fees: if r.done() { 0 } else { r.u128()? },
        ema7_daily_gross_wins: if r.done() { 0 } else { r.u128()? },
        ema30_daily_gross_wins: if r.done() { 0 } else { r.u128()? },
        ratcheted_lp_target: if r.done() { 0 } else { r.u128()? },
        solvent_streak_days: if r.done() { 0 } else { r.u64()? },
        activated_through_period: if r.done() { 0 } else { r.u64()? },
    };
    r.done().then_some(p)
}

/// An obligation's leaf (`State::biz_obligations`).
pub fn biz_obligation(o: &Obligation) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&o.account.0);
    w.u32(o.product.0);
    w.u32(o.policy_version);
    w.u128(o.locked);
    w.u128(o.worst);
    w.u128(o.basis);
    w.u128(o.basis_frac);
    issuance_rule(&mut w, &o.issuance_rule);
    w.u64(o.delay_closes);
    w.u64(o.window);
    w.u64(o.activity);
    if let Some(permitted) = o.fee_permitted {
        w.bool(permitted);
    }
    w.0
}

/// The obligation its leaf holds.
pub fn read_biz_obligation(bytes: &[u8]) -> Option<Obligation> {
    let mut r = Reader::new(bytes);
    let o = Obligation {
        account: AccountId(r.arr()?),
        product: ProductId(r.u32()?),
        policy_version: r.u32()?,
        locked: r.u128()?,
        worst: r.u128()?,
        basis: r.u128()?,
        basis_frac: r.u128()?,
        issuance_rule: read_issuance_rule(&mut r)?,
        delay_closes: r.u64()?,
        window: r.u64()?,
        activity: r.u64()?,
        fee_permitted: if r.done() { None } else { Some(r.bool()?) },
    };
    r.done().then_some(o)
}

/// A queued unfunded claim's leaf (`State::biz_queue`).
pub fn biz_queued(q: &PoolQueued) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&q.account.0);
    w.u128(q.owed);
    w.u64(q.obligation);
    w.0
}

/// The queue entry its leaf holds.
pub fn read_biz_queued(bytes: &[u8]) -> Option<PoolQueued> {
    let mut r = Reader::new(bytes);
    let q = PoolQueued {
        account: AccountId(r.arr()?),
        owed: r.u128()?,
        obligation: r.u64()?,
    };
    r.done().then_some(q)
}

/// A funded claim's leaf (`State::biz_claims`).
pub fn biz_funded(c: &FundedClaim) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&c.account.0);
    w.u128(c.owed);
    w.u64(c.obligation);
    w.0
}

/// The funded claim its leaf holds.
pub fn read_biz_funded(bytes: &[u8]) -> Option<FundedClaim> {
    let mut r = Reader::new(bytes);
    let c = FundedClaim {
        account: AccountId(r.arr()?),
        owed: r.u128()?,
        obligation: r.u64()?,
    };
    r.done().then_some(c)
}

/// A holder's leaf (`State::biz_accounts`).
pub fn biz_holder(a: &HolderAccount) -> Vec<u8> {
    let mut w = Writer::default();
    w.count(a.pending.len());
    for (period, units) in &a.pending {
        w.u64(*period);
        w.u128(*units);
    }
    w.u128(a.eligible);
    w.u128(a.frac);
    w.u128(a.checkpoint);
    w.u128(a.accrued);
    w.u128(a.accrued_frac);
    w.u128(a.claimed);
    w.u128(a.cum_basis);
    w.count(a.issue_rem.len());
    for e in &a.issue_rem {
        w.u128(e.num);
        w.u128(e.den);
        w.u128(e.q);
        w.u128(e.r);
    }
    w.u64(a.minted_day);
    w.u128(a.minted_today);
    w.0
}

/// The holder its leaf holds.
pub fn read_biz_holder(bytes: &[u8]) -> Option<HolderAccount> {
    let mut r = Reader::new(bytes);
    let mut pending = Vec::new();
    for _ in 0..r.count_of(24)? {
        pending.push((r.u64()?, r.u128()?));
    }
    let a_eligible = r.u128()?;
    let a_frac = r.u128()?;
    let a_checkpoint = r.u128()?;
    let a_accrued = r.u128()?;
    let a_accrued_frac = r.u128()?;
    let a_claimed = r.u128()?;
    let a_cum_basis = r.u128()?;
    let mut issue_rem = Vec::new();
    for _ in 0..r.count_of(64)? {
        issue_rem.push(IssueRem {
            num: r.u128()?,
            den: r.u128()?,
            q: r.u128()?,
            r: r.u128()?,
        });
    }
    let a = HolderAccount {
        pending,
        eligible: a_eligible,
        frac: a_frac,
        checkpoint: a_checkpoint,
        accrued: a_accrued,
        accrued_frac: a_accrued_frac,
        claimed: a_claimed,
        cum_basis: a_cum_basis,
        issue_rem,
        minted_day: if r.done() { 0 } else { r.u64()? },
        minted_today: if r.done() { 0 } else { r.u128()? },
    };
    r.done().then_some(a)
}

/// A product entry's leaf (`State::biz_products`).
pub fn biz_product(e: &ProductEntry) -> Vec<u8> {
    let mut w = Writer::default();
    product_entry(&mut w, e);
    w.0
}

/// The product entry its leaf holds.
pub fn read_biz_product(bytes: &[u8]) -> Option<ProductEntry> {
    let mut r = Reader::new(bytes);
    let e = read_product_entry(&mut r)?;
    r.done().then_some(e)
}

fn payee_ref(w: &mut Writer, y: &PayeeRef) {
    w.u8(y.kind);
    w.fixed(&y.id);
}

fn read_payee_ref(r: &mut Reader<'_>) -> Option<PayeeRef> {
    Some(PayeeRef {
        kind: r.u8()?,
        id: r.arr()?,
    })
}

fn fee_leg(w: &mut Writer, l: &FeeLeg) {
    match &l.payee {
        None => w.u8(0),
        Some(y) => {
            w.u8(1);
            payee_ref(w, y);
        }
    }
    w.u128(l.amount);
}

fn read_fee_leg(r: &mut Reader<'_>) -> Option<FeeLeg> {
    Some(FeeLeg {
        payee: match r.u8()? {
            0 => None,
            1 => Some(read_payee_ref(r)?),
            _ => return None,
        },
        amount: r.u128()?,
    })
}

fn receipt_key(w: &mut Writer, k: &ReceiptKey) {
    w.u32(k.business.0);
    w.u32(k.product.0);
    w.u64(k.activity);
}

fn read_receipt_key(r: &mut Reader<'_>) -> Option<ReceiptKey> {
    Some(ReceiptKey {
        business: BusinessId(r.u32()?),
        product: ProductId(r.u32()?),
        activity: r.u64()?,
    })
}

/// A receipt's leaf (`State::biz_receipts`).
pub fn biz_receipt(x: &Receipt) -> Vec<u8> {
    let mut w = Writer::default();
    receipt_key(&mut w, &x.key);
    w.u32(x.policy_version);
    match x.account {
        None => w.u8(0),
        Some(id) => {
            w.u8(1);
            w.fixed(&id.0);
        }
    }
    w.u64(x.height);
    w.u32(x.item);
    w.u128(x.amount);
    asset(&mut w, x.asset);
    revenue_source(&mut w, &x.kind);
    w.0
}

fn rake_attribution(w: &mut Writer, r: &RakeAttribution) {
    w.u32(r.business.0);
    w.u32(r.product.0);
    w.u64(r.match_id);
    w.fixed(&r.account.0);
    attribution_format(w, r.format);
    w.u128(r.attributed);
    w.u128(r.charged);
    w.u32(r.policy_version);
    w.u64(r.height);
    w.u32(r.item);
}

fn read_rake_attribution(r: &mut Reader<'_>) -> Option<RakeAttribution> {
    Some(RakeAttribution {
        business: BusinessId(r.u32()?),
        product: ProductId(r.u32()?),
        match_id: r.u64()?,
        account: AccountId(r.arr()?),
        format: read_attribution_format(r)?,
        attributed: r.u128()?,
        charged: r.u128()?,
        policy_version: r.u32()?,
        height: r.u64()?,
        item: r.u32()?,
    })
}

/// A match's leaf (`State::biz_matches`).
pub fn biz_match(m: &MatchRake) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(m.charged);
    w.u128(m.attributed);
    w.u128(m.fees);
    w.count(m.records.len());
    for r in &m.records {
        rake_attribution(&mut w, r);
    }
    w.0
}

/// The match its leaf holds.
pub fn read_biz_match(bytes: &[u8]) -> Option<MatchRake> {
    let mut r = Reader::new(bytes);
    let mut records = Vec::new();
    let m = MatchRake {
        charged: r.u128()?,
        attributed: r.u128()?,
        fees: r.u128()?,
        records: {
            for _ in 0..r.count_of(96)? {
                records.push(read_rake_attribution(&mut r)?);
            }
            records
        },
    };
    r.done().then_some(m)
}

/// The receipt its leaf holds.
pub fn read_biz_receipt(bytes: &[u8]) -> Option<Receipt> {
    let mut r = Reader::new(bytes);
    let x = Receipt {
        key: read_receipt_key(&mut r)?,
        policy_version: r.u32()?,
        account: match r.u8()? {
            0 => None,
            1 => Some(AccountId(r.arr()?)),
            _ => return None,
        },
        height: r.u64()?,
        item: r.u32()?,
        amount: r.u128()?,
        asset: read_asset(&mut r)?,
        kind: read_revenue_source(&mut r)?,
    };
    r.done().then_some(x)
}

fn rake_report(w: &mut Writer, r: &RakeReport) {
    w.u64(r.match_id);
    w.u128(r.attributed);
    w.u128(r.charged);
}

fn read_rake_report(r: &mut Reader<'_>) -> Option<RakeReport> {
    Some(RakeReport {
        match_id: r.u64()?,
        attributed: r.u128()?,
        charged: r.u128()?,
    })
}

/// A `TableInput::Pool` call's bytes (`biz::PoolCall`).
pub fn pool_call(w: &mut Writer, call: &PoolCall) {
    match call {
        PoolCall::Accept {
            account,
            product,
            terms,
        } => {
            w.u8(0);
            w.fixed(&account.0);
            w.u32(product.0);
            w.u128(terms.locked);
            w.u128(terms.worst);
            w.u128(terms.basis);
            w.u128(terms.basis_frac);
            w.bool(terms.long);
        }
        PoolCall::SettleActivity {
            obligation,
            returned,
            fees,
            rake,
        } => {
            w.u8(1);
            w.u64(*obligation);
            w.u128(*returned);
            w.count(fees.len());
            for l in fees {
                fee_leg(w, l);
            }
            match rake {
                None => w.u8(0),
                Some(r) => {
                    w.u8(1);
                    rake_report(w, r);
                }
            }
        }
        PoolCall::RecordRevenue { receipt } => {
            w.u8(2);
            w.bytes(&biz_receipt(receipt));
        }
        PoolCall::RefundObligation { obligation } => {
            w.u8(3);
            w.u64(*obligation);
        }
        PoolCall::AcceptFromHold {
            lobby: l,
            key,
            product,
            terms,
        } => {
            w.u8(4);
            lobby(w, l);
            w.fixed(&key.0);
            w.u32(product.0);
            w.u128(terms.locked);
            w.u128(terms.worst);
            w.u128(terms.basis);
            w.u128(terms.basis_frac);
            w.bool(terms.long);
        }
    }
}

/// The `PoolCall` its bytes hold.
pub fn read_pool_call(r: &mut Reader<'_>) -> Option<PoolCall> {
    Some(match r.u8()? {
        0 => PoolCall::Accept {
            account: AccountId(r.arr()?),
            product: ProductId(r.u32()?),
            terms: mine_kernel::biz::AcceptTerms {
                locked: r.u128()?,
                worst: r.u128()?,
                basis: r.u128()?,
                basis_frac: r.u128()?,
                long: r.bool()?,
            },
        },
        1 => PoolCall::SettleActivity {
            obligation: r.u64()?,
            returned: r.u128()?,
            fees: {
                let mut v = Vec::new();
                for _ in 0..r.count_of(17)? {
                    v.push(read_fee_leg(r)?);
                }
                v
            },
            rake: match r.u8()? {
                0 => None,
                1 => Some(read_rake_report(r)?),
                _ => return None,
            },
        },
        2 => PoolCall::RecordRevenue {
            receipt: read_biz_receipt(r.bytes()?)?,
        },
        3 => PoolCall::RefundObligation {
            obligation: r.u64()?,
        },
        4 => PoolCall::AcceptFromHold {
            lobby: read_lobby(r)?,
            key: AccountId(r.arr()?),
            product: ProductId(r.u32()?),
            terms: mine_kernel::biz::AcceptTerms {
                locked: r.u128()?,
                worst: r.u128()?,
                basis: r.u128()?,
                basis_frac: r.u128()?,
                long: r.bool()?,
            },
        },
        _ => return None,
    })
}

/// A `ChainInput::PoolAdmin` call's bytes (`biz::PoolAdmin`).
pub fn pool_admin(w: &mut Writer, call: &PoolAdmin) {
    match call {
        PoolAdmin::Propose { manifest } => {
            w.u8(0);
            biz_manifest(w, manifest);
        }
        PoolAdmin::Qualify { gates } => {
            w.u8(1);
            gates_evidence(w, gates);
        }
        PoolAdmin::Activate => w.u8(2),
        PoolAdmin::Amend { manifest, epoch } => {
            w.u8(3);
            w.u64(*epoch);
            biz_manifest(w, manifest);
        }
        PoolAdmin::AdmitProduct { entry } => {
            w.u8(4);
            product_entry(w, entry);
        }
        PoolAdmin::RetireProduct { product } => {
            w.u8(5);
            w.u32(product.0);
        }
        PoolAdmin::SetAdmission { open } => {
            w.u8(6);
            w.bool(*open);
        }
        PoolAdmin::EmergencyPause => w.u8(7),
        PoolAdmin::WindDown { epoch } => {
            w.u8(8);
            w.u64(*epoch);
        }
        PoolAdmin::Close { period } => {
            w.u8(9);
            w.u64(*period);
        }
        PoolAdmin::Grant { amount } => {
            w.u8(10);
            w.u128(*amount);
        }
        PoolAdmin::Retire => w.u8(11),
        PoolAdmin::PayPayable { payee } => {
            w.u8(12);
            payee_ref(w, payee);
        }
    }
}

/// The `PoolAdmin` its bytes hold.
pub fn read_pool_admin(r: &mut Reader<'_>) -> Option<PoolAdmin> {
    Some(match r.u8()? {
        0 => PoolAdmin::Propose {
            manifest: read_biz_manifest(r)?,
        },
        1 => PoolAdmin::Qualify {
            gates: read_gates_evidence(r)?,
        },
        2 => PoolAdmin::Activate,
        3 => PoolAdmin::Amend {
            epoch: r.u64()?,
            manifest: read_biz_manifest(r)?,
        },
        4 => PoolAdmin::AdmitProduct {
            entry: read_product_entry(r)?,
        },
        5 => PoolAdmin::RetireProduct {
            product: ProductId(r.u32()?),
        },
        6 => PoolAdmin::SetAdmission { open: r.bool()? },
        7 => PoolAdmin::EmergencyPause,
        8 => PoolAdmin::WindDown { epoch: r.u64()? },
        9 => PoolAdmin::Close { period: r.u64()? },
        10 => PoolAdmin::Grant { amount: r.u128()? },
        11 => PoolAdmin::Retire,
        12 => PoolAdmin::PayPayable {
            payee: read_payee_ref(r)?,
        },
        _ => return None,
    })
}

// ---- Drop-token spot markets (docs/build/TRADE-SPOT-MARKETS.md; `mine_kernel::spot`) ----

/// A spot asset's bytes (`SpotAsset`).
pub fn spot_asset(w: &mut Writer, a: mine_kernel::SpotAsset) {
    match a {
        mine_kernel::SpotAsset::Edge => w.u8(0),
        mine_kernel::SpotAsset::Biz(b) => {
            w.u8(1);
            w.u32(b.0);
        }
    }
}
// ===============================================================================================
// PERP (docs/build/PERP-PRODUCT.md): the `ku` leaves and the product's call payloads.
// ===============================================================================================

use mine_kernel::perp::{
    PayoutConvention, PerpCall, PerpIssuance, PerpMarket, PerpPosition, PerpRules, PerpUnderlier,
    PerpUserCall,
};
use mine_kernel::underlier::{
    AdmissionRecord, DailySample, FillSide, GapSamples, HeadQuote, LiabilityBound, ListingState,
    Mark, MarkTransform, NdfManifest, SampleSource, StaleLiqPolicy, Stat,
};

fn fill_side(w: &mut Writer, s: &FillSide) {
    w.u8(match s {
        FillSide::Long => 0,
        FillSide::Short => 1,
    });
}

fn read_fill_side(r: &mut Reader<'_>) -> Option<FillSide> {
    match r.u8()? {
        0 => Some(FillSide::Long),
        1 => Some(FillSide::Short),
        _ => None,
    }
}

fn listing_state(w: &mut Writer, s: &ListingState) {
    w.u8(match s {
        ListingState::Active => 0,
        ListingState::Degraded => 1,
        ListingState::Settled => 2,
        ListingState::Terminated => 3,
        ListingState::Void => 4,
    });
}

fn read_listing_state(r: &mut Reader<'_>) -> Option<ListingState> {
    Some(match r.u8()? {
        0 => ListingState::Active,
        1 => ListingState::Degraded,
        2 => ListingState::Settled,
        3 => ListingState::Terminated,
        4 => ListingState::Void,
        _ => return None,
    })
}

fn liability_bound(w: &mut Writer, b: &LiabilityBound) {
    match b {
        LiabilityBound::MaxWinPerPosition(cap) => {
            w.u8(0);
            w.u128(*cap);
        }
        LiabilityBound::MaxOpenInterest(cap) => {
            w.u8(1);
            w.u128(*cap);
        }
        LiabilityBound::BoundedPayout => w.u8(2),
        LiabilityBound::ProportionalMaxWin {
            max_move_bps,
            max_win,
        } => {
            w.u8(3);
            w.u32(*max_move_bps);
            w.u128(*max_win);
        }
    }
}

/// A spot asset from its bytes.
pub fn read_spot_asset(r: &mut Reader<'_>) -> Option<mine_kernel::SpotAsset> {
    match r.u8()? {
        0 => Some(mine_kernel::SpotAsset::Edge),
        1 => Some(mine_kernel::SpotAsset::Biz(BusinessId(r.u32()?))),
        _ => None,
    }
}

/// A spot swap side's bytes (`SpotSide`).
pub fn spot_side(w: &mut Writer, s: mine_kernel::SpotSide) {
    w.u8(match s {
        mine_kernel::SpotSide::SellMine => 0,
        mine_kernel::SpotSide::SellToken => 1,
    });
}

/// A spot swap side from its bytes.
pub fn read_spot_side(r: &mut Reader<'_>) -> Option<mine_kernel::SpotSide> {
    match r.u8()? {
        0 => Some(mine_kernel::SpotSide::SellMine),
        1 => Some(mine_kernel::SpotSide::SellToken),
        _ => None,
    }
}

/// A spot pool's leaf (`State::spot_pools`).
pub fn spot_pool(p: &mine_kernel::spot::SpotPool) -> Vec<u8> {
    let mine_kernel::spot::SpotPool {
        mine_reserve,
        token_reserve,
        lp_supply,
        fee_bps,
        holder_fee_bps,
        fees_to_holders,
        active,
        twap_cur_sum,
        twap_cur_ms,
        twap_prev_sum,
        twap_prev_ms,
        twap_bucket_start_ms,
        last_twap_ms,
        last_twap_price,
        lp_reward_index,
        lp_reward_reserve,
        lp_eligible_shares,
    } = *p;
    let mut w = Writer::default();
    w.u128(mine_reserve);
    w.u128(token_reserve);
    w.u128(lp_supply);
    w.u32(fee_bps);
    w.u32(holder_fee_bps);
    w.u128(fees_to_holders);
    w.bool(active);
    w.u128(twap_cur_sum);
    w.u64(twap_cur_ms);
    w.u128(twap_prev_sum);
    w.u64(twap_prev_ms);
    w.u64(twap_bucket_start_ms);
    w.u64(last_twap_ms);
    w.u128(last_twap_price);
    w.u128(lp_reward_index);
    w.u128(lp_reward_reserve);
    w.u128(lp_eligible_shares);
    w.0
}

/// A spot pool from its leaf.
pub fn read_spot_pool(leaf: &[u8]) -> Option<mine_kernel::spot::SpotPool> {
    let mut r = Reader::new(leaf);
    let p = mine_kernel::spot::SpotPool {
        mine_reserve: r.u128()?,
        token_reserve: r.u128()?,
        lp_supply: r.u128()?,
        fee_bps: r.u32()?,
        holder_fee_bps: r.u32()?,
        fees_to_holders: r.u128()?,
        active: r.bool()?,
        twap_cur_sum: if r.done() { 0 } else { r.u128()? },
        twap_cur_ms: if r.done() { 0 } else { r.u64()? },
        twap_prev_sum: if r.done() { 0 } else { r.u128()? },
        twap_prev_ms: if r.done() { 0 } else { r.u64()? },
        twap_bucket_start_ms: if r.done() { 0 } else { r.u64()? },
        last_twap_ms: if r.done() { 0 } else { r.u64()? },
        last_twap_price: if r.done() { 0 } else { r.u128()? },
        lp_reward_index: if r.done() { 0 } else { r.u128()? },
        lp_reward_reserve: if r.done() { 0 } else { r.u128()? },
        lp_eligible_shares: if r.done() { 0 } else { r.u128()? },
    };
    r.done().then_some(p)
}

/// Encodes a permissionless [`SpotLpReward`] leaf (`State::spot_lp_rewards`).
pub fn spot_lp_reward(r: &mine_kernel::SpotLpReward) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(r.eligible_shares);
    w.u128(r.pending_shares);
    w.u64(r.pending_eligible_epoch);
    w.u128(r.reward_index);
    w.u128(r.accrued_mine);
    w.0
}

/// Decodes a [`SpotLpReward`] leaf.
pub fn read_spot_lp_reward(bytes: &[u8]) -> Option<mine_kernel::SpotLpReward> {
    let mut r = Reader::new(bytes);
    let rew = mine_kernel::SpotLpReward {
        eligible_shares: r.u128()?,
        pending_shares: r.u128()?,
        pending_eligible_epoch: r.u64()?,
        reward_index: r.u128()?,
        accrued_mine: r.u128()?,
    };
    r.done().then_some(rew)
}
fn read_liability_bound(r: &mut Reader<'_>) -> Option<LiabilityBound> {
    Some(match r.u8()? {
        0 => LiabilityBound::MaxWinPerPosition(r.u128()?),
        1 => LiabilityBound::MaxOpenInterest(r.u128()?),
        2 => LiabilityBound::BoundedPayout,
        3 => LiabilityBound::ProportionalMaxWin {
            max_move_bps: r.u32()?,
            max_win: r.u128()?,
        },
        _ => return None,
    })
}

fn mark_transform(w: &mut Writer, t: &MarkTransform) {
    match t {
        MarkTransform::Identity => w.u8(0),
        MarkTransform::Reference => w.u8(1),
        MarkTransform::BandedLive { band_bps } => {
            w.u8(2);
            w.u32(*band_bps);
        }
        MarkTransform::WindowedStat {
            source,
            window,
            stat,
        } => {
            w.u8(3);
            w.u8(match source {
                SampleSource::DailyCloses => 0,
                SampleSource::HeadPrices => 1,
            });
            w.u32(*window);
            w.u8(match stat {
                Stat::Mean => 0,
                Stat::Median => 1,
            });
        }
    }
}

fn read_mark_transform(r: &mut Reader<'_>) -> Option<MarkTransform> {
    Some(match r.u8()? {
        0 => MarkTransform::Identity,
        1 => MarkTransform::Reference,
        2 => MarkTransform::BandedLive { band_bps: r.u32()? },
        3 => MarkTransform::WindowedStat {
            source: match r.u8()? {
                0 => SampleSource::DailyCloses,
                1 => SampleSource::HeadPrices,
                _ => return None,
            },
            window: r.u32()?,
            stat: match r.u8()? {
                0 => Stat::Mean,
                1 => Stat::Median,
                _ => return None,
            },
        },
        _ => return None,
    })
}

fn ndf_manifest(w: &mut Writer, m: &NdfManifest) {
    w.u32(m.first_contract);
    w.u64(m.max_obs_age_blocks);
    w.u8(match m.gap_samples {
        GapSamples::CountAsObserved => 0,
        GapSamples::Exclude => 1,
    });
    mark_transform(w, &m.transform);
    w.u8(match m.stale_liq_policy {
        StaleLiqPolicy::LiquidateAtLastMark => 0,
        StaleLiqPolicy::SuspendLiquidation => 1,
    });
    w.u32(m.max_liquidations_per_block);
    w.u32(m.entry_bps);
    w.u32(m.exit_bps);
    w.u32(m.max_slippage_bps);
    w.u64(m.expiry_admission_cutoff);
    w.u128(m.max_liability);
    liability_bound(w, &m.liability_bound);
    w.u128(m.market_budget);
    w.u128(m.aggregate_budget);
    w.u32(m.max_leverage);
    w.u128(m.max_position_margin);
    w.u128(m.max_position_notional);
    w.u128(m.min_depth);
    w.u32(m.gate_bps);
    w.u128(m.min_manip_cost);
    w.u32(m.worst_mark_gap_bps);
    w.u32(m.liquidation_buffer_bps);
}

fn read_ndf_manifest(r: &mut Reader<'_>) -> Option<NdfManifest> {
    Some(NdfManifest {
        first_contract: r.u32()?,
        max_obs_age_blocks: r.u64()?,
        gap_samples: match r.u8()? {
            0 => GapSamples::CountAsObserved,
            1 => GapSamples::Exclude,
            _ => return None,
        },
        transform: read_mark_transform(r)?,
        stale_liq_policy: match r.u8()? {
            0 => StaleLiqPolicy::LiquidateAtLastMark,
            1 => StaleLiqPolicy::SuspendLiquidation,
            _ => return None,
        },
        max_liquidations_per_block: r.u32()?,
        entry_bps: r.u32()?,
        exit_bps: r.u32()?,
        max_slippage_bps: r.u32()?,
        expiry_admission_cutoff: r.u64()?,
        max_liability: r.u128()?,
        liability_bound: read_liability_bound(r)?,
        market_budget: r.u128()?,
        aggregate_budget: r.u128()?,
        max_leverage: r.u32()?,
        max_position_margin: r.u128()?,
        max_position_notional: r.u128()?,
        min_depth: r.u128()?,
        gate_bps: r.u32()?,
        min_manip_cost: r.u128()?,
        worst_mark_gap_bps: r.u32()?,
        liquidation_buffer_bps: r.u32()?,
    })
}

fn admission_record(w: &mut Writer, a: &AdmissionRecord) {
    w.u64(a.admitted_at);
    w.u32(a.admitted_contract);
    w.u128(a.min_depth);
    w.u32(a.gate_bps);
    w.u128(a.min_manip_cost);
    w.u128(a.manip_cost_estimate);
    w.u32(a.worst_mark_gap_bps);
    w.u32(a.liquidation_buffer_bps);
    w.u32(a.admitted_leverage);
}

fn read_admission_record(r: &mut Reader<'_>) -> Option<AdmissionRecord> {
    Some(AdmissionRecord {
        admitted_at: r.u64()?,
        admitted_contract: r.u32()?,
        min_depth: r.u128()?,
        gate_bps: r.u32()?,
        min_manip_cost: r.u128()?,
        manip_cost_estimate: r.u128()?,
        worst_mark_gap_bps: r.u32()?,
        liquidation_buffer_bps: r.u32()?,
        admitted_leverage: r.u32()?,
    })
}

fn daily_sample(w: &mut Writer, d: &DailySample) {
    w.u64(d.day);
    w.u128(d.price);
    w.u64(d.height);
    w.u8(u8::from(d.gap_filled));
}

fn read_daily_sample(r: &mut Reader<'_>) -> Option<DailySample> {
    Some(DailySample {
        day: r.u64()?,
        price: r.u128()?,
        height: r.u64()?,
        gap_filled: r.bool()?,
    })
}

fn head_quote(w: &mut Writer, q: &HeadQuote) {
    w.u64(q.height);
    w.u128(q.price);
}

fn read_head_quote(r: &mut Reader<'_>) -> Option<HeadQuote> {
    Some(HeadQuote {
        height: r.u64()?,
        price: r.u128()?,
    })
}

fn payout_convention(w: &mut Writer, p: &Option<PayoutConvention>) {
    match p {
        None => w.u8(0),
        Some(PayoutConvention::LinearReturn) => w.u8(1),
    }
}

fn read_payout_convention(r: &mut Reader<'_>) -> Option<Option<PayoutConvention>> {
    Some(match r.u8()? {
        0 => None,
        1 => Some(PayoutConvention::LinearReturn),
        _ => return None,
    })
}

fn issuance_timing(w: &mut Writer, t: &IssuanceTiming) {
    w.u8(match t {
        IssuanceTiming::AtAccept => 0,
        IssuanceTiming::AtSettle => 1,
        IssuanceTiming::AtPeriodClose => 2,
    })
}

fn read_issuance_timing(r: &mut Reader<'_>) -> Option<IssuanceTiming> {
    Some(match r.u8()? {
        0 => IssuanceTiming::AtAccept,
        1 => IssuanceTiming::AtSettle,
        2 => IssuanceTiming::AtPeriodClose,
        _ => return None,
    })
}

fn issuance_basis(w: &mut Writer, b: &IssuanceBasis) {
    w.u8(match b {
        IssuanceBasis::ExpectedCost => 0,
        IssuanceBasis::SettledLoss => 1,
        IssuanceBasis::AttributedRevenue => 2,
        IssuanceBasis::CumulativeCurve => 3,
    })
}

fn read_issuance_basis(r: &mut Reader<'_>) -> Option<IssuanceBasis> {
    Some(match r.u8()? {
        0 => IssuanceBasis::ExpectedCost,
        1 => IssuanceBasis::SettledLoss,
        2 => IssuanceBasis::AttributedRevenue,
        3 => IssuanceBasis::CumulativeCurve,
        _ => return None,
    })
}

fn perp_issuance(w: &mut Writer, p: &Option<PerpIssuance>) {
    match p {
        None => w.u8(0),
        Some(i) => {
            w.u8(1);
            issuance_timing(w, &i.timing);
            issuance_basis(w, &i.basis);
        }
    }
}

fn read_perp_issuance(r: &mut Reader<'_>) -> Option<Option<PerpIssuance>> {
    Some(match r.u8()? {
        0 => None,
        1 => Some(PerpIssuance {
            timing: read_issuance_timing(r)?,
            basis: read_issuance_basis(r)?,
        }),
        _ => return None,
    })
}

fn perp_rules(w: &mut Writer, p: &PerpRules) {
    payout_convention(w, &p.payout);
    perp_issuance(w, &p.issuance);
    w.u128(p.min_position_margin);
    w.u32(p.admission_stop_trigger);
    w.u32(p.hold_bps);
    w.u32(p.vault_bps);
    w.u32(p.payee_bps);
    match &p.payee {
        None => w.u8(0),
        Some(y) => {
            w.u8(1);
            payee_ref(w, y);
        }
    }
    w.u8(u8::from(p.allow_increase));
    w.u8(u8::from(p.force_close_at_cutoff));
}

fn read_perp_rules(r: &mut Reader<'_>) -> Option<PerpRules> {
    Some(PerpRules {
        payout: read_payout_convention(r)?,
        issuance: read_perp_issuance(r)?,
        min_position_margin: r.u128()?,
        admission_stop_trigger: r.u32()?,
        hold_bps: r.u32()?,
        vault_bps: r.u32()?,
        payee_bps: r.u32()?,
        payee: match r.u8()? {
            0 => None,
            1 => Some(read_payee_ref(r)?),
            _ => return None,
        },
        allow_increase: r.bool()?,
        force_close_at_cutoff: r.bool()?,
    })
}

fn mark(w: &mut Writer, m: &Mark) {
    w.u128(m.price);
    w.u64(m.height);
}

fn read_mark(r: &mut Reader<'_>) -> Option<Mark> {
    Some(Mark {
        price: r.u128()?,
        height: r.u64()?,
    })
}

fn perp_underlier(w: &mut Writer, src: PerpUnderlier) {
    match src {
        PerpUnderlier::Ndf => w.u8(0),
        PerpUnderlier::Spot(asset) => {
            w.u8(1);
            spot_asset(w, asset);
        }
    }
}

fn read_perp_underlier(r: &mut Reader<'_>) -> Option<PerpUnderlier> {
    Some(match r.u8()? {
        0 => PerpUnderlier::Ndf,
        1 => PerpUnderlier::Spot(read_spot_asset(r)?),
        _ => return None,
    })
}

/// A PERP listing's leaf (`State::perp_markets`): the manifest, the admission record it
/// stands under, the product-layer rules, and the persisted observation windows.
pub fn perp_market(m: &PerpMarket) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(m.business.0);
    w.u32(m.underlier);
    perp_underlier(&mut w, m.source);
    ndf_manifest(&mut w, &m.manifest);
    admission_record(&mut w, &m.record);
    perp_rules(&mut w, &m.rules);
    listing_state(&mut w, &m.state);
    w.u32(m.live_contract);
    match &m.last_mark {
        None => w.u8(0),
        Some(last) => {
            w.u8(1);
            mark(&mut w, last);
        }
    }
    w.u8(u8::from(m.seen));
    w.count(m.samples.len());
    for d in &m.samples {
        daily_sample(&mut w, d);
    }
    w.count(m.head_quotes.len());
    for q in &m.head_quotes {
        head_quote(&mut w, q);
    }
    w.u128(m.oi_long);
    w.u128(m.oi_short);
    w.u128(m.worst_sum);
    w.u32(m.positions);
    w.u32(m.starved);
    w.u8(u8::from(m.admission_stopped));
    w.0
}

/// The PERP listing its leaf holds.
pub fn read_perp_market(bytes: &[u8]) -> Option<PerpMarket> {
    let mut r = Reader::new(bytes);
    let business = BusinessId(r.u32()?);
    let underlier = r.u32()?;
    let source = read_perp_underlier(&mut r)?;
    let manifest = read_ndf_manifest(&mut r)?;
    let record = read_admission_record(&mut r)?;
    let rules = read_perp_rules(&mut r)?;
    let state = read_listing_state(&mut r)?;
    let live_contract = r.u32()?;
    let last_mark = match r.u8()? {
        0 => None,
        1 => Some(read_mark(&mut r)?),
        _ => return None,
    };
    let seen = r.bool()?;
    let mut samples = Vec::new();
    for _ in 0..r.count_of(33)? {
        samples.push(read_daily_sample(&mut r)?);
    }
    let mut head_quotes = Vec::new();
    for _ in 0..r.count_of(24)? {
        head_quotes.push(read_head_quote(&mut r)?);
    }
    let m = PerpMarket {
        business,
        underlier,
        source,
        manifest,
        record,
        rules,
        state,
        live_contract,
        last_mark,
        seen,
        samples,
        head_quotes,
        oi_long: r.u128()?,
        oi_short: r.u128()?,
        worst_sum: r.u128()?,
        positions: r.u32()?,
        starved: r.u32()?,
        admission_stopped: match r.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    r.done().then_some(m)
}

/// A PERP position's leaf (`State::perp_positions`).
pub fn perp_position(p: &PerpPosition) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(p.market.0);
    w.u32(p.contract);
    fill_side(&mut w, &p.side);
    w.u128(p.entry);
    w.u128(p.notional);
    w.u32(p.leverage);
    w.u128(p.boundary);
    w.u64(p.opened);
    w.u32(p.rules_version);
    w.u128(p.accrued);
    w.u8(u8::from(p.settling));
    w.0
}

/// The PERP position its leaf holds.
pub fn read_perp_position(bytes: &[u8]) -> Option<PerpPosition> {
    let mut r = Reader::new(bytes);
    let p = PerpPosition {
        market: ProductId(r.u32()?),
        contract: r.u32()?,
        side: read_fill_side(&mut r)?,
        entry: r.u128()?,
        notional: r.u128()?,
        leverage: r.u32()?,
        boundary: r.u128()?,
        opened: r.u64()?,
        rules_version: r.u32()?,
        accrued: r.u128()?,
        settling: r.bool()?,
    };
    r.done().then_some(p)
}

/// A spot resting limit order's leaf (`State::spot_limits`).
pub fn spot_limit(l: &mine_kernel::spot::SpotLimit) -> Vec<u8> {
    let mine_kernel::spot::SpotLimit {
        side,
        amount,
        min_out,
        price_key,
    } = *l;
    let mut w = Writer::default();
    spot_side(&mut w, side);
    w.u128(amount);
    w.u128(min_out);
    w.u128(price_key);
    w.0
}

/// A spot resting limit order from its leaf.
pub fn read_spot_limit(leaf: &[u8]) -> Option<mine_kernel::spot::SpotLimit> {
    let mut r = Reader::new(leaf);
    let l = mine_kernel::spot::SpotLimit {
        side: read_spot_side(&mut r)?,
        amount: r.u128()?,
        min_out: r.u128()?,
        price_key: r.u128()?,
    };
    r.done().then_some(l)
}
/// An index row's leaf (`State::perp_open`): presence alone is the row's value.
pub fn perp_open(_: &()) -> Vec<u8> {
    Vec::new()
}

/// A `TxBody::Perp` call's bytes (`perp::PerpUserCall`).
pub fn perp_user_call(w: &mut Writer, call: &PerpUserCall) {
    match call {
        PerpUserCall::Open {
            market,
            side,
            margin,
            leverage,
            expect,
        } => {
            w.u8(0);
            w.u32(market.0);
            fill_side(w, side);
            w.u128(*margin);
            w.u32(*leverage);
            match expect {
                None => w.u8(0),
                Some(e) => {
                    w.u8(1);
                    w.u128(*e);
                }
            }
        }
        PerpUserCall::Increase {
            obligation,
            add_margin,
            add_notional,
        } => {
            w.u8(1);
            w.u64(*obligation);
            w.u128(*add_margin);
            w.u128(*add_notional);
        }
        PerpUserCall::Reduce {
            obligation,
            keep_margin,
            keep_notional,
        } => {
            w.u8(2);
            w.u64(*obligation);
            w.u128(*keep_margin);
            w.u128(*keep_notional);
        }
        PerpUserCall::Close { obligation, expect } => {
            w.u8(3);
            w.u64(*obligation);
            match expect {
                None => w.u8(0),
                Some(e) => {
                    w.u8(1);
                    w.u128(*e);
                }
            }
        }
    }
}

/// The `PerpUserCall` its bytes hold.
pub fn read_perp_user_call(r: &mut Reader<'_>) -> Option<PerpUserCall> {
    Some(match r.u8()? {
        0 => PerpUserCall::Open {
            market: ProductId(r.u32()?),
            side: read_fill_side(r)?,
            margin: r.u128()?,
            leverage: r.u32()?,
            expect: match r.u8()? {
                0 => None,
                1 => Some(r.u128()?),
                _ => return None,
            },
        },
        1 => PerpUserCall::Increase {
            obligation: r.u64()?,
            add_margin: r.u128()?,
            add_notional: r.u128()?,
        },
        2 => PerpUserCall::Reduce {
            obligation: r.u64()?,
            keep_margin: r.u128()?,
            keep_notional: r.u128()?,
        },
        3 => PerpUserCall::Close {
            obligation: r.u64()?,
            expect: match r.u8()? {
                0 => None,
                1 => Some(r.u128()?),
                _ => return None,
            },
        },
        _ => return None,
    })
}

/// A `ChainInput::Perp` call's bytes (`perp::PerpCall`).
pub fn perp_call(w: &mut Writer, call: &PerpCall) {
    match call {
        PerpCall::AdmitListing {
            business,
            product,
            manifest,
            rules,
            rules_hash,
        } => {
            w.u8(0);
            w.u32(business.0);
            w.u32(product.0);
            ndf_manifest(w, manifest);
            perp_rules(w, rules);
            w.fixed(rules_hash);
        }
        PerpCall::Readmit { product } => {
            w.u8(1);
            w.u32(product.0);
        }
        PerpCall::AdmitSpotListing {
            business,
            product,
            asset,
            manifest,
            rules,
            rules_hash,
        } => {
            w.u8(2);
            w.u32(business.0);
            w.u32(product.0);
            spot_asset(w, *asset);
            ndf_manifest(w, manifest);
            perp_rules(w, rules);
            w.fixed(rules_hash);
        }
    }
}

/// The `PerpCall` its bytes hold.
pub fn read_perp_call(r: &mut Reader<'_>) -> Option<PerpCall> {
    Some(match r.u8()? {
        0 => PerpCall::AdmitListing {
            business: BusinessId(r.u32()?),
            product: ProductId(r.u32()?),
            manifest: read_ndf_manifest(r)?,
            rules: read_perp_rules(r)?,
            rules_hash: r.arr()?,
        },
        1 => PerpCall::Readmit {
            product: ProductId(r.u32()?),
        },
        2 => PerpCall::AdmitSpotListing {
            business: BusinessId(r.u32()?),
            product: ProductId(r.u32()?),
            asset: read_spot_asset(r)?,
            manifest: read_ndf_manifest(r)?,
            rules: read_perp_rules(r)?,
            rules_hash: r.arr()?,
        },
        _ => return None,
    })
}

/// An MM rebalancing guard venue (`mm_guard::MmVenue`).
pub fn mm_venue(w: &mut Writer, venue: mine_kernel::MmVenue) {
    match venue {
        mine_kernel::MmVenue::Ndf => w.u8(0),
        mine_kernel::MmVenue::Spot(asset) => {
            w.u8(1);
            spot_asset(w, asset);
        }
    }
}

/// The `MmVenue` its bytes hold.
pub fn read_mm_venue(r: &mut Reader<'_>) -> Option<mine_kernel::MmVenue> {
    Some(match r.u8()? {
        0 => mine_kernel::MmVenue::Ndf,
        1 => mine_kernel::MmVenue::Spot(read_spot_asset(r)?),
        _ => return None,
    })
}

// ===============================================================================================
// Curated ART (`docs/design/ART-VERTICAL.md`): `ka\x01`/`ka\x02` leaves and `ArtAdmin` payload.
// ===============================================================================================

/// Curated ART release leaf (`State::art_releases`, `ka\x01<release_id>`): 194-byte big-endian
/// layout (186-byte core + 8-byte `reveal_delay_blocks` for `AUD-03`).
pub fn art_release(rel: &mine_kernel::ArtRelease) -> Vec<u8> {
    let mine_kernel::ArtRelease {
        release_id,
        artist,
        code_hash,
        curve_kind,
        p0,
        p_cap,
        param_a,
        param_b,
        max_active,
        max_mints,
        active_supply,
        next_serial,
        reserve,
        mint_fee_bps,
        burn_fee_bps,
        artist_mint_bps,
        artist_burn_bps,
        secondary_fee_bps,
        artist_secondary_bps,
        open_height,
        paused,
        reveal_delay_blocks,
        surplus_pool,
        surplus_index_scaled,
    } = *rel;
    let mut w = Writer::default();
    w.u32(release_id);
    w.fixed(&artist.0);
    w.fixed(&code_hash);
    w.u8(curve_kind);
    w.u128(p0);
    w.u128(p_cap);
    w.u128(param_a);
    w.u128(param_b);
    w.u32(max_active);
    w.u32(max_mints);
    w.u32(active_supply);
    w.u32(next_serial);
    w.u128(reserve);
    w.u16(mint_fee_bps);
    w.u16(burn_fee_bps);
    w.u16(artist_mint_bps);
    w.u16(artist_burn_bps);
    w.u16(secondary_fee_bps);
    w.u16(artist_secondary_bps);
    w.u64(open_height);
    w.bool(paused);
    w.u64(reveal_delay_blocks);
    if surplus_pool != 0 || surplus_index_scaled != 0 {
        w.u128(surplus_pool);
        w.u128(surplus_index_scaled);
    }
    w.0
}

/// The `ArtRelease` its canonical 194-byte `ka\x01` leaf holds.
pub fn read_art_release(bytes: &[u8]) -> Option<mine_kernel::ArtRelease> {
    let mut r = Reader::new(bytes);
    let release_id = r.u32()?;
    let artist = AccountId(r.arr()?);
    let code_hash = r.arr()?;
    let curve_kind = r.u8()?;
    let p0 = r.u128()?;
    let p_cap = r.u128()?;
    let param_a = r.u128()?;
    let param_b = r.u128()?;
    let max_active = r.u32()?;
    let max_mints = r.u32()?;
    let active_supply = r.u32()?;
    let next_serial = r.u32()?;
    let reserve = r.u128()?;
    let mint_fee_bps = r.u16()?;
    let burn_fee_bps = r.u16()?;
    let artist_mint_bps = r.u16()?;
    let artist_burn_bps = r.u16()?;
    let secondary_fee_bps = r.u16()?;
    let artist_secondary_bps = r.u16()?;
    let open_height = r.u64()?;
    let paused = r.bool()?;
    let reveal_delay_blocks = r.u64()?;
    let (surplus_pool, surplus_index_scaled) = if r.done() {
        (0, 0)
    } else {
        let sp = r.u128()?;
        let si = r.u128()?;
        if sp == 0 && si == 0 {
            return None;
        }
        (sp, si)
    };
    let rel = mine_kernel::ArtRelease {
        release_id,
        artist,
        code_hash,
        curve_kind,
        p0,
        p_cap,
        param_a,
        param_b,
        max_active,
        max_mints,
        active_supply,
        next_serial,
        reserve,
        mint_fee_bps,
        burn_fee_bps,
        artist_mint_bps,
        artist_burn_bps,
        secondary_fee_bps,
        artist_secondary_bps,
        open_height,
        paused,
        reveal_delay_blocks,
        surplus_pool,
        surplus_index_scaled,
    };
    r.done().then_some(rel)
}

/// Curated ART token leaf (`State::art_tokens`, `ka\x02<release_id><serial>`): 158-byte big-endian
/// layout (148-byte core + 1-byte `revealed` + 8-byte `reveal_height` + 1-byte `ask_mode`).
pub fn art_token(tok: &mine_kernel::ArtToken) -> Vec<u8> {
    let mine_kernel::ArtToken {
        release_id,
        serial,
        owner,
        seed,
        mint_height,
        mint_price,
        burned,
        burn_height,
        burn_payout,
        listed,
        ask_mode,
        ask_price,
        ask_height,
        ask_fee_bps,
        revealed,
        reveal_height,
        mint_surplus_index_scaled,
    } = *tok;
    let mut w = Writer::default();
    w.u32(release_id);
    w.u32(serial);
    w.fixed(&owner.0);
    w.fixed(&seed);
    w.u64(mint_height);
    w.u128(mint_price);
    w.bool(burned);
    w.u64(burn_height);
    w.u128(burn_payout);
    w.bool(listed);
    w.u128(ask_price);
    w.u64(ask_height);
    w.u16(ask_fee_bps);
    w.bool(revealed);
    w.u64(reveal_height);
    w.u8(ask_mode);
    if mint_surplus_index_scaled != 0 {
        w.u128(mint_surplus_index_scaled);
    }
    w.0
}

/// The `ArtToken` its canonical 158-byte `ka\x02` leaf holds (also decodes legacy 157-byte leaves).
pub fn read_art_token(bytes: &[u8]) -> Option<mine_kernel::ArtToken> {
    let mut r = Reader::new(bytes);
    let release_id = r.u32()?;
    let serial = r.u32()?;
    let owner = AccountId(r.arr()?);
    let seed = r.arr()?;
    let mint_height = r.u64()?;
    let mint_price = r.u128()?;
    let burned = r.bool()?;
    let burn_height = r.u64()?;
    let burn_payout = r.u128()?;
    let listed = r.bool()?;
    let ask_price = r.u128()?;
    let ask_height = r.u64()?;
    let ask_fee_bps = r.u16()?;
    let revealed = r.bool()?;
    let reveal_height = r.u64()?;
    let ask_mode = if r.done() {
        mine_kernel::art::ASK_MODE_FIXED
    } else {
        let mode = r.u8()?;
        if mode > mine_kernel::art::ASK_MODE_CURVE_PLUS {
            return None;
        }
        mode
    };
    let mint_surplus_index_scaled = if r.done() {
        0
    } else {
        let v = r.u128()?;
        if v == 0 {
            return None;
        }
        v
    };
    let tok = mine_kernel::ArtToken {
        release_id,
        serial,
        owner,
        seed,
        mint_height,
        mint_price,
        burned,
        burn_height,
        burn_payout,
        listed,
        ask_mode,
        ask_price,
        ask_height,
        ask_fee_bps,
        revealed,
        reveal_height,
        mint_surplus_index_scaled,
    };
    r.done().then_some(tok)
}

/// On-chain ART dependency leaf (`State::art_dependencies`, `ka\x06<dep_id>`).
pub fn art_dependency(dep: &mine_kernel::ArtDependency) -> Vec<u8> {
    let mine_kernel::ArtDependency {
        dep_id,
        name_version,
        compression,
        chunk_count,
        stored_bytes,
        uncompressed_bytes,
        stored_blake3,
        stored_sha256,
        uncompressed_blake3,
        uncompressed_sha256,
        sealed,
    } = dep;
    let mut w = Writer::default();
    w.u32(*dep_id);
    w.bytes(name_version);
    w.u8(*compression);
    w.u32(*chunk_count);
    w.u32(*stored_bytes);
    w.u32(*uncompressed_bytes);
    w.fixed(stored_blake3);
    w.fixed(stored_sha256);
    w.fixed(uncompressed_blake3);
    w.fixed(uncompressed_sha256);
    w.bool(*sealed);
    w.0
}

/// The `ArtDependency` its `ka\x06` leaf holds.
pub fn read_art_dependency(bytes: &[u8]) -> Option<mine_kernel::ArtDependency> {
    let mut r = Reader::new(bytes);
    let dep = mine_kernel::ArtDependency {
        dep_id: r.u32()?,
        name_version: r.bytes()?.to_vec(),
        compression: r.u8()?,
        chunk_count: r.u32()?,
        stored_bytes: r.u32()?,
        uncompressed_bytes: r.u32()?,
        stored_blake3: r.arr()?,
        stored_sha256: r.arr()?,
        uncompressed_blake3: r.arr()?,
        uncompressed_sha256: r.arr()?,
        sealed: r.bool()?,
    };
    r.done().then_some(dep)
}

/// On-chain ART release script metadata leaf (`State::art_release_scripts`, `ka\x04<release_id>`).
pub fn art_release_script(script: &mine_kernel::ArtReleaseScript) -> Vec<u8> {
    let mine_kernel::ArtReleaseScript {
        release_id,
        bundle_format,
        compression,
        entry_point,
        trait_schema,
        dependency_ids,
        chunk_count,
        stored_bytes,
        uncompressed_bytes,
        stored_blake3,
        stored_sha256,
        uncompressed_blake3,
        uncompressed_sha256,
        code_hash_blake3,
        code_hash_sha256,
        sealed,
    } = script;
    let mut w = Writer::default();
    w.u32(*release_id);
    w.u8(*bundle_format);
    w.u8(*compression);
    w.bytes(entry_point);
    w.bytes(trait_schema);
    w.count(dependency_ids.len());
    for &dep_id in dependency_ids {
        w.u32(dep_id);
    }
    w.u32(*chunk_count);
    w.u32(*stored_bytes);
    w.u32(*uncompressed_bytes);
    w.fixed(stored_blake3);
    w.fixed(stored_sha256);
    w.fixed(uncompressed_blake3);
    w.fixed(uncompressed_sha256);
    w.fixed(code_hash_blake3);
    w.fixed(code_hash_sha256);
    w.bool(*sealed);
    w.0
}

/// The `ArtReleaseScript` its `ka\x04` leaf holds.
pub fn read_art_release_script(bytes: &[u8]) -> Option<mine_kernel::ArtReleaseScript> {
    let mut r = Reader::new(bytes);
    let release_id = r.u32()?;
    let bundle_format = r.u8()?;
    let compression = r.u8()?;
    let entry_point = r.bytes()?.to_vec();
    let trait_schema = r.bytes()?.to_vec();
    let dep_count = r.count_of(4)?;
    let mut dependency_ids = Vec::with_capacity(dep_count);
    for _ in 0..dep_count {
        dependency_ids.push(r.u32()?);
    }
    let script = mine_kernel::ArtReleaseScript {
        release_id,
        bundle_format,
        compression,
        entry_point,
        trait_schema,
        dependency_ids,
        chunk_count: r.u32()?,
        stored_bytes: r.u32()?,
        uncompressed_bytes: r.u32()?,
        stored_blake3: r.arr()?,
        stored_sha256: r.arr()?,
        uncompressed_blake3: r.arr()?,
        uncompressed_sha256: r.arr()?,
        code_hash_blake3: r.arr()?,
        code_hash_sha256: r.arr()?,
        sealed: r.bool()?,
    };
    r.done().then_some(script)
}

/// A `ChainInput::ArtAdmin` call's bytes (`art::ArtAdmin`).
pub fn art_admin(w: &mut Writer, call: &mine_kernel::ArtAdmin) {
    match call {
        mine_kernel::ArtAdmin::AdmitRelease { spec } => {
            w.u8(0);
            w.u32(spec.release_id);
            w.fixed(&spec.artist.0);
            w.fixed(&spec.code_hash);
            w.u8(spec.curve_kind);
            w.u128(spec.p0);
            w.u128(spec.p_cap);
            w.u128(spec.param_a);
            w.u128(spec.param_b);
            w.u32(spec.max_active);
            w.u32(spec.max_mints);
            w.u16(spec.mint_fee_bps);
            w.u16(spec.burn_fee_bps);
            w.u16(spec.artist_mint_bps);
            w.u16(spec.artist_burn_bps);
            w.u16(spec.secondary_fee_bps);
            w.u16(spec.artist_secondary_bps);
            w.u64(spec.open_height);
            w.u64(spec.reveal_delay_blocks);
        }
        mine_kernel::ArtAdmin::SetReleasePaused { release_id, paused } => {
            w.u8(1);
            w.u32(*release_id);
            w.bool(*paused);
        }
        mine_kernel::ArtAdmin::RegisterDependency { dep } => {
            w.u8(2);
            w.u32(dep.dep_id);
            w.bytes(&dep.name_version);
            w.u8(dep.compression);
            w.u32(dep.chunk_count);
            w.u32(dep.stored_bytes);
            w.u32(dep.uncompressed_bytes);
            w.fixed(&dep.stored_blake3);
            w.fixed(&dep.stored_sha256);
            w.fixed(&dep.uncompressed_blake3);
            w.fixed(&dep.uncompressed_sha256);
        }
        mine_kernel::ArtAdmin::UploadDependencyChunk {
            dep_id,
            chunk_index,
            data,
        } => {
            w.u8(3);
            w.u32(*dep_id);
            w.u32(*chunk_index);
            w.bytes(data);
        }
        mine_kernel::ArtAdmin::SealDependency { dep_id } => {
            w.u8(4);
            w.u32(*dep_id);
        }
        mine_kernel::ArtAdmin::RegisterReleaseScript { script } => {
            w.u8(5);
            w.u32(script.release_id);
            w.u8(script.bundle_format);
            w.u8(script.compression);
            w.bytes(&script.entry_point);
            w.bytes(&script.trait_schema);
            w.count(script.dependency_ids.len());
            for &dep_id in &script.dependency_ids {
                w.u32(dep_id);
            }
            w.u32(script.chunk_count);
            w.u32(script.stored_bytes);
            w.u32(script.uncompressed_bytes);
            w.fixed(&script.stored_blake3);
            w.fixed(&script.stored_sha256);
            w.fixed(&script.uncompressed_blake3);
            w.fixed(&script.uncompressed_sha256);
            w.fixed(&script.code_hash_blake3);
            w.fixed(&script.code_hash_sha256);
        }
        mine_kernel::ArtAdmin::UploadReleaseScriptChunk {
            release_id,
            chunk_index,
            data,
        } => {
            w.u8(6);
            w.u32(*release_id);
            w.u32(*chunk_index);
            w.bytes(data);
        }
        mine_kernel::ArtAdmin::SealReleaseScript { release_id } => {
            w.u8(7);
            w.u32(*release_id);
        }
    }
}

/// The `ArtAdmin` its bytes hold.
pub fn read_art_admin(r: &mut Reader<'_>) -> Option<mine_kernel::ArtAdmin> {
    Some(match r.u8()? {
        0 => mine_kernel::ArtAdmin::AdmitRelease {
            spec: Box::new(mine_kernel::ArtReleaseSpec {
                release_id: r.u32()?,
                artist: AccountId(r.arr()?),
                code_hash: r.arr()?,
                curve_kind: r.u8()?,
                p0: r.u128()?,
                p_cap: r.u128()?,
                param_a: r.u128()?,
                param_b: r.u128()?,
                max_active: r.u32()?,
                max_mints: r.u32()?,
                mint_fee_bps: r.u16()?,
                burn_fee_bps: r.u16()?,
                artist_mint_bps: r.u16()?,
                artist_burn_bps: r.u16()?,
                secondary_fee_bps: r.u16()?,
                artist_secondary_bps: r.u16()?,
                open_height: r.u64()?,
                reveal_delay_blocks: r.u64()?,
            }),
        },
        1 => mine_kernel::ArtAdmin::SetReleasePaused {
            release_id: r.u32()?,
            paused: r.bool()?,
        },
        2 => mine_kernel::ArtAdmin::RegisterDependency {
            dep: Box::new(mine_kernel::ArtDependencySpec {
                dep_id: r.u32()?,
                name_version: r.bytes()?.to_vec(),
                compression: r.u8()?,
                chunk_count: r.u32()?,
                stored_bytes: r.u32()?,
                uncompressed_bytes: r.u32()?,
                stored_blake3: r.arr()?,
                stored_sha256: r.arr()?,
                uncompressed_blake3: r.arr()?,
                uncompressed_sha256: r.arr()?,
            }),
        },
        3 => mine_kernel::ArtAdmin::UploadDependencyChunk {
            dep_id: r.u32()?,
            chunk_index: r.u32()?,
            data: r.bytes()?.to_vec(),
        },
        4 => mine_kernel::ArtAdmin::SealDependency { dep_id: r.u32()? },
        5 => {
            let release_id = r.u32()?;
            let bundle_format = r.u8()?;
            let compression = r.u8()?;
            let entry_point = r.bytes()?.to_vec();
            let trait_schema = r.bytes()?.to_vec();
            let dep_count = r.count_of(4)?;
            let mut dependency_ids = Vec::with_capacity(dep_count);
            for _ in 0..dep_count {
                dependency_ids.push(r.u32()?);
            }
            mine_kernel::ArtAdmin::RegisterReleaseScript {
                script: Box::new(mine_kernel::ArtReleaseScriptSpec {
                    release_id,
                    bundle_format,
                    compression,
                    entry_point,
                    trait_schema,
                    dependency_ids,
                    chunk_count: r.u32()?,
                    stored_bytes: r.u32()?,
                    uncompressed_bytes: r.u32()?,
                    stored_blake3: r.arr()?,
                    stored_sha256: r.arr()?,
                    uncompressed_blake3: r.arr()?,
                    uncompressed_sha256: r.arr()?,
                    code_hash_blake3: r.arr()?,
                    code_hash_sha256: r.arr()?,
                }),
            }
        }
        6 => mine_kernel::ArtAdmin::UploadReleaseScriptChunk {
            release_id: r.u32()?,
            chunk_index: r.u32()?,
            data: r.bytes()?.to_vec(),
        },
        7 => mine_kernel::ArtAdmin::SealReleaseScript {
            release_id: r.u32()?,
        },
        _ => return None,
    })
}

/// The MM rebalancing guard leaf (`State::mm_guard`, key `kG`).
pub fn mm_guard(g: &mine_kernel::MmGuardState) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(g.window);
    w.u128(g.window_used);
    w.u64(g.total_actions);
    w.u128(g.total_volume_mine);
    w.u128(g.ndf_buy);
    w.u128(g.ndf_sell);
    w.count(g.spot_inventory.len());
    for (asset, amount) in &g.spot_inventory {
        spot_asset(&mut w, *asset);
        w.u128(*amount);
    }
    w.count(g.venues.len());
    for (venue, vs) in &g.venues {
        mm_venue(&mut w, *venue);
        w.u128(vs.anchor_price);
        w.u64(vs.anchor_window);
        w.u64(vs.last_anchor_height);
        w.u128(vs.window_used);
        w.u64(vs.last_rebalance_height);
        w.u64(vs.actions);
        w.u128(vs.volume_mine);
    }
    w.0
}

/// The `MmGuardState` its `kG` leaf holds.
pub fn read_mm_guard(bytes: &[u8]) -> Option<mine_kernel::MmGuardState> {
    let mut r = Reader::new(bytes);
    let window = r.u64()?;
    let window_used = r.u128()?;
    let total_actions = r.u64()?;
    let total_volume_mine = r.u128()?;
    let ndf_buy = r.u128()?;
    let ndf_sell = r.u128()?;
    let mut spot_inventory = mine_kernel::store::Map::new();
    for _ in 0..r.count_of(17)? {
        let asset = read_spot_asset(&mut r)?;
        spot_inventory.insert(asset, r.u128()?);
    }
    let mut venues = mine_kernel::store::Map::new();
    for _ in 0..r.count_of(81)? {
        let venue = read_mm_venue(&mut r)?;
        let vs = mine_kernel::MmVenueState {
            anchor_price: r.u128()?,
            anchor_window: r.u64()?,
            last_anchor_height: r.u64()?,
            window_used: r.u128()?,
            last_rebalance_height: r.u64()?,
            actions: r.u64()?,
            volume_mine: r.u128()?,
        };
        venues.insert(venue, vs);
    }
    let g = mine_kernel::MmGuardState {
        window,
        window_used,
        total_actions,
        total_volume_mine,
        ndf_buy,
        ndf_sell,
        spot_inventory,
        venues,
    };
    r.done().then_some(g)
}

/// Encodes the MEME market leaf.
pub fn meme_market(m: &mine_kernel::meme_curve::Market) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(m.opens_at);
    w.u128(m.curve.mine_reserve);
    w.u128(m.curve.meme_supply);
    w.u128(m.product_fees);
    w.u128(m.mine_fees);
    match m.last_trade {
        None => w.u8(0),
        Some(t) => {
            w.u8(1);
            side(&mut w, t.side);
            w.u64(t.height);
            w.u128(t.mine);
            w.u128(t.meme);
        }
    }
    w.0
}

/// Reads the MEME market leaf.
pub fn read_meme_market(bytes: &[u8]) -> Option<mine_kernel::meme_curve::Market> {
    use mine_kernel::meme_curve::{Curve, Market, Trade};
    let mut r = Reader::new(bytes);
    let opens_at = r.u64()?;
    let curve = Curve {
        mine_reserve: r.u128()?,
        meme_supply: r.u128()?,
    };
    let product_fees = r.u128()?;
    let mine_fees = r.u128()?;
    let last_trade = match r.u8()? {
        0 => None,
        1 => Some(Trade {
            side: read_side(&mut r)?,
            height: r.u64()?,
            mine: r.u128()?,
            meme: r.u128()?,
        }),
        _ => return None,
    };
    r.done().then_some(Market {
        opens_at,
        curve,
        product_fees,
        mine_fees,
        last_trade,
    })
}

/// Global bridge state leaf (`kX`, D-505).
pub fn bridge_state(b: &BridgeState) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(b.issuer_mode as u8);
    w.bool(b.paused);
    for v in [
        b.mint_cap,
        b.hourly_in_cap,
        b.hourly_out_cap,
        b.daily_out_cap,
        b.total_minted,
        b.total_burned,
        b.hour_in,
        b.hour_out,
        b.day_out,
    ] {
        w.u128(v);
    }
    w.u64(b.last_hour);
    w.u64(b.last_day);
    w.0
}

/// Reads the global bridge state leaf (`kX`).
pub fn read_bridge_state(bytes: &[u8]) -> Option<BridgeState> {
    let mut r = Reader::new(bytes);
    let issuer_mode = match r.u8()? {
        0 => BridgeIssuerMode::Disabled,
        1 => BridgeIssuerMode::CanonicalVault,
        2 => BridgeIssuerMode::NativeCctp,
        _ => return None,
    };
    let b = BridgeState {
        issuer_mode,
        paused: r.bool()?,
        mint_cap: r.u128()?,
        hourly_in_cap: r.u128()?,
        hourly_out_cap: r.u128()?,
        daily_out_cap: r.u128()?,
        total_minted: r.u128()?,
        total_burned: r.u128()?,
        hour_in: r.u128()?,
        hour_out: r.u128()?,
        day_out: r.u128()?,
        last_hour: r.u64()?,
        last_day: r.u64()?,
    };
    r.done().then_some(b)
}

/// Encodes a [`mine_kernel::QuotedMarket`].
pub fn quoted_market(w: &mut Writer, m: mine_kernel::QuotedMarket) {
    match m {
        mine_kernel::QuotedMarket::Ndf => w.u8(0),
        mine_kernel::QuotedMarket::Spot(a) => {
            w.u8(1);
            spot_asset(w, a);
        }
        mine_kernel::QuotedMarket::Perp(p) => {
            w.u8(2);
            w.u32(p.0);
        }
        mine_kernel::QuotedMarket::Odds(id) => {
            w.u8(3);
            w.u32(id);
        }
    }
}

/// Decodes a [`mine_kernel::QuotedMarket`].
pub fn read_quoted_market(r: &mut Reader<'_>) -> Option<mine_kernel::QuotedMarket> {
    Some(match r.u8()? {
        0 => mine_kernel::QuotedMarket::Ndf,
        1 => mine_kernel::QuotedMarket::Spot(read_spot_asset(r)?),
        2 => mine_kernel::QuotedMarket::Perp(mine_kernel::ProductId(r.u32()?)),
        3 => mine_kernel::QuotedMarket::Odds(r.u32()?),
        _ => return None,
    })
}

/// Encodes a [`mine_kernel::FeeProduct`].
pub fn fee_product(w: &mut Writer, p: mine_kernel::FeeProduct) {
    match p {
        mine_kernel::FeeProduct::Meme => w.u8(0),
        mine_kernel::FeeProduct::Odds => w.u8(1),
        mine_kernel::FeeProduct::Perp => w.u8(2),
        mine_kernel::FeeProduct::Ndf => w.u8(3),
        mine_kernel::FeeProduct::Art => w.u8(4),
        mine_kernel::FeeProduct::Spot(a) => {
            w.u8(5);
            spot_asset(w, a);
        }
    }
}

/// Decodes a [`mine_kernel::FeeProduct`].
pub fn read_fee_product(r: &mut Reader<'_>) -> Option<mine_kernel::FeeProduct> {
    Some(match r.u8()? {
        0 => mine_kernel::FeeProduct::Meme,
        1 => mine_kernel::FeeProduct::Odds,
        2 => mine_kernel::FeeProduct::Perp,
        3 => mine_kernel::FeeProduct::Ndf,
        4 => mine_kernel::FeeProduct::Art,
        5 => mine_kernel::FeeProduct::Spot(read_spot_asset(r)?),
        _ => return None,
    })
}

/// Encodes an [`mine_kernel::OddsSide`].
pub fn odds_side(w: &mut Writer, s: mine_kernel::OddsSide) {
    w.u8(match s {
        mine_kernel::OddsSide::Buy => 0,
        mine_kernel::OddsSide::Sell => 1,
    });
}

/// Decodes an [`mine_kernel::OddsSide`].
pub fn read_odds_side(r: &mut Reader<'_>) -> Option<mine_kernel::OddsSide> {
    match r.u8()? {
        0 => Some(mine_kernel::OddsSide::Buy),
        1 => Some(mine_kernel::OddsSide::Sell),
        _ => None,
    }
}

/// Encodes an [`mine_kernel::OddsOutcome`].
pub fn odds_outcome(w: &mut Writer, o: mine_kernel::OddsOutcome) {
    w.u8(match o {
        mine_kernel::OddsOutcome::Yes => 0,
        mine_kernel::OddsOutcome::No => 1,
    });
}

/// Decodes an [`mine_kernel::OddsOutcome`].
pub fn read_odds_outcome(r: &mut Reader<'_>) -> Option<mine_kernel::OddsOutcome> {
    match r.u8()? {
        0 => Some(mine_kernel::OddsOutcome::Yes),
        1 => Some(mine_kernel::OddsOutcome::No),
        _ => None,
    }
}

fn odds_resolution(w: &mut Writer, res: mine_kernel::OddsResolution) {
    w.u8(match res {
        mine_kernel::OddsResolution::Yes => 0,
        mine_kernel::OddsResolution::No => 1,
        mine_kernel::OddsResolution::Void => 2,
    });
}

fn read_odds_resolution(r: &mut Reader<'_>) -> Option<mine_kernel::OddsResolution> {
    match r.u8()? {
        0 => Some(mine_kernel::OddsResolution::Yes),
        1 => Some(mine_kernel::OddsResolution::No),
        2 => Some(mine_kernel::OddsResolution::Void),
        _ => None,
    }
}

/// Encodes an [`mine_kernel::OddsSource`].
pub fn odds_source(w: &mut Writer, src: &mine_kernel::OddsSource) {
    use mine_kernel::{HousePredicate, OddsSource};
    match src {
        OddsSource::HouseRound {
            round,
            game,
            predicate,
            excluded,
        } => {
            w.u8(0);
            w.u64(*round);
            w.u32(game.0);
            w.u8(match predicate {
                HousePredicate::FinishesAhead => 0,
                HousePredicate::UnderHalfStake => 1,
            });
            w.count(excluded.len());
            for a in excluded {
                w.fixed(&a.0);
            }
        }
        OddsSource::TableMatch {
            table,
            seat_index,
            excluded,
        } => {
            w.u8(1);
            w.u64(table.0);
            w.u8(*seat_index);
            w.count(excluded.len());
            for a in excluded {
                w.fixed(&a.0);
            }
        }
        OddsSource::BizMatch {
            business,
            product,
            match_id,
            seat_account,
            excluded,
        } => {
            w.u8(2);
            w.u32(business.0);
            w.u32(product.0);
            w.u64(*match_id);
            w.fixed(&seat_account.0);
            w.count(excluded.len());
            for a in excluded {
                w.fixed(&a.0);
            }
        }
        OddsSource::SeasonCheckpoint {
            season_id,
            checkpoint_height,
            is_final,
        } => {
            w.u8(3);
            w.u32(*season_id);
            w.u64(*checkpoint_height);
            w.u8(u8::from(*is_final));
        }
    }
}

/// Decodes an [`mine_kernel::OddsSource`].
pub fn read_odds_source(r: &mut Reader<'_>) -> Option<mine_kernel::OddsSource> {
    use mine_kernel::{BusinessId, GameId, HousePredicate, OddsSource, ProductId, TableId};
    Some(match r.u8()? {
        0 => {
            let round = r.u64()?;
            let game = GameId(r.u32()?);
            let predicate = match r.u8()? {
                0 => HousePredicate::FinishesAhead,
                1 => HousePredicate::UnderHalfStake,
                _ => return None,
            };
            let n = r.count_of(32)?;
            let mut excluded = Vec::with_capacity(n);
            for _ in 0..n {
                excluded.push(AccountId(r.arr()?));
            }
            OddsSource::HouseRound {
                round,
                game,
                predicate,
                excluded,
            }
        }
        1 => {
            let table = TableId(r.u64()?);
            let seat_index = r.u8()?;
            let n = r.count_of(32)?;
            let mut excluded = Vec::with_capacity(n);
            for _ in 0..n {
                excluded.push(AccountId(r.arr()?));
            }
            OddsSource::TableMatch {
                table,
                seat_index,
                excluded,
            }
        }
        2 => {
            let business = BusinessId(r.u32()?);
            let product = ProductId(r.u32()?);
            let match_id = r.u64()?;
            let seat_account = AccountId(r.arr()?);
            let n = r.count_of(32)?;
            let mut excluded = Vec::with_capacity(n);
            for _ in 0..n {
                excluded.push(AccountId(r.arr()?));
            }
            OddsSource::BizMatch {
                business,
                product,
                match_id,
                seat_account,
                excluded,
            }
        }
        3 => OddsSource::SeasonCheckpoint {
            season_id: r.u32()?,
            checkpoint_height: r.u64()?,
            is_final: match r.u8()? {
                0 => false,
                1 => true,
                _ => return None,
            },
        },
        _ => return None,
    })
}

/// Encodes `State::quoting_vault` (`kVg`).
pub fn quoting_vault(v: &mine_kernel::ProtocolVault) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(u8::from(v.enabled));
    w.u128(v.initial_capital);
    w.u32(v.vault_fee_bps);
    w.u32(v.maker_rebate_bps);
    w.u128(v.maker_rebate_pool);
    w.u128(v.fees_earned);
    w.u128(v.realized_profit);
    w.u128(v.realized_loss);
    w.u64(v.rebate_epoch);
    w.u128(v.rebates_paid_total);
    w.u64(v.last_sample_ms);
    w.0
}

/// Decodes `State::quoting_vault` (`kVg`).
pub fn read_quoting_vault(bytes: &[u8]) -> Option<mine_kernel::ProtocolVault> {
    let mut r = Reader::new(bytes);
    let enabled = match r.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let v = mine_kernel::ProtocolVault {
        enabled,
        initial_capital: r.u128()?,
        vault_fee_bps: r.u32()?,
        maker_rebate_bps: r.u32()?,
        maker_rebate_pool: r.u128()?,
        fees_earned: r.u128()?,
        realized_profit: r.u128()?,
        realized_loss: r.u128()?,
        rebate_epoch: r.u64()?,
        rebates_paid_total: r.u128()?,
        last_sample_ms: r.u64()?,
    };
    r.done().then_some(v)
}

/// Encodes a [`mine_kernel::VaultMarket`] leaf (`kVm`).
pub fn vault_market(m: &mine_kernel::VaultMarket) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(m.max_mine_inventory);
    w.u128(m.max_base_inventory);
    w.u128(m.deployed_mine);
    w.u128(m.base_inventory);
    w.u128(m.min_quote_mine);
    w.u128(m.fees_earned);
    w.u128(m.realized_profit);
    w.u128(m.realized_loss);
    w.u8(u8::from(m.active));
    w.0
}

/// Decodes a [`mine_kernel::VaultMarket`] leaf (`kVm`).
pub fn read_vault_market(bytes: &[u8]) -> Option<mine_kernel::VaultMarket> {
    let mut r = Reader::new(bytes);
    let m = mine_kernel::VaultMarket {
        max_mine_inventory: r.u128()?,
        max_base_inventory: r.u128()?,
        deployed_mine: r.u128()?,
        base_inventory: r.u128()?,
        min_quote_mine: r.u128()?,
        fees_earned: r.u128()?,
        realized_profit: r.u128()?,
        realized_loss: r.u128()?,
        active: match r.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    r.done().then_some(m)
}

/// Encodes a [`mine_kernel::FeeBucket`] leaf (`kVf`).
pub fn fee_bucket(b: &mine_kernel::FeeBucket) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(b.product_stakers_total);
    w.u128(b.mine_stakers_total);
    w.u128(b.vault_fees_total);
    w.u128(b.maker_rebates_total);
    w.0
}

/// Decodes a [`mine_kernel::FeeBucket`] leaf (`kVf`).
pub fn read_fee_bucket(bytes: &[u8]) -> Option<mine_kernel::FeeBucket> {
    let mut r = Reader::new(bytes);
    let b = mine_kernel::FeeBucket {
        product_stakers_total: r.u128()?,
        mine_stakers_total: r.u128()?,
        vault_fees_total: r.u128()?,
        maker_rebates_total: r.u128()?,
    };
    r.done().then_some(b)
}

/// Validator economic bond leaf (`kY`, D-505).
pub fn validator_bond(b: &ValidatorBond) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(b.mine_bond);
    w.fixed(&b.l1_bond_commitment);
    w.u64(b.jailed_until);
    w.0
}

/// Reads a validator economic bond leaf (`kY`).
pub fn read_validator_bond(bytes: &[u8]) -> Option<ValidatorBond> {
    let mut r = Reader::new(bytes);
    let b = ValidatorBond {
        mine_bond: r.u128()?,
        l1_bond_commitment: r.arr()?,
        jailed_until: r.u64()?,
    };
    r.done().then_some(b)
}

/// External oracle price feed leaf (`kF`, D-505).
pub fn oracle_feed(f: &OracleFeedState) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(f.price);
    w.u128(f.conf);
    w.u64(f.publish_time_ms);
    w.bool(f.degraded);
    w.0
}

/// Reads an external oracle price feed leaf (`kF`).
pub fn read_oracle_feed(bytes: &[u8]) -> Option<OracleFeedState> {
    let mut r = Reader::new(bytes);
    let f = OracleFeedState {
        price: r.u128()?,
        conf: r.u128()?,
        publish_time_ms: r.u64()?,
        degraded: r.bool()?,
    };
    r.done().then_some(f)
}

/// Refundable storage deposit record (D-505).
pub fn storage_deposit(d: &StorageDeposit) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&d.owner.0);
    w.u128(d.deposit);
    w.u64(d.expires_height);
    w.0
}

/// Reads a refundable storage deposit record.
pub fn read_storage_deposit(bytes: &[u8]) -> Option<StorageDeposit> {
    let mut r = Reader::new(bytes);
    let d = StorageDeposit {
        owner: AccountId(r.arr()?),
        deposit: r.u128()?,
        expires_height: r.u64()?,
    };
    r.done().then_some(d)
}

/// D-497 bitset loss-claim airdrop configuration.
pub fn loss_claim_config(c: &LossClaimConfig) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&c.merkle_root);
    w.u128(c.pool_cap);
    w.u128(c.claimed_total);
    w.u64(c.expires_height);
    w.u64(c.snapshot_cutoff_ms);
    w.u16(c.max_rate_bps);
    w.u16(c.max_vlr);
    w.u16(c.ve_lock_bps);
    w.0
}

/// Reads a D-497 bitset loss-claim airdrop configuration.
pub fn read_loss_claim_config(bytes: &[u8]) -> Option<LossClaimConfig> {
    let mut r = Reader::new(bytes);
    let c = LossClaimConfig {
        merkle_root: r.arr()?,
        pool_cap: r.u128()?,
        claimed_total: r.u128()?,
        expires_height: r.u64()?,
        snapshot_cutoff_ms: if r.done() { 0 } else { r.u64()? },
        max_rate_bps: if r.done() { 0 } else { r.u16()? },
        max_vlr: if r.done() { 0 } else { r.u16()? },
        ve_lock_bps: if r.done() { 0 } else { r.u16()? },
    };
    r.done().then_some(c)
}

/// D-437 Season 1 1-year linear points-farming state leaf (`kL\x02`).
pub fn season1_points_state(c: &Season1PointsState) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&c.merkle_root);
    w.u32(c.current_epoch);
    w.u64(c.launch_ms);
    w.u128(c.pool_cap);
    w.u128(c.claimed_total);
    w.u64(c.expires_height);
    w.0
}

/// Reads a D-437 Season 1 1-year linear points-farming state leaf (`kL\x02`).
pub fn read_season1_points_state(bytes: &[u8]) -> Option<Season1PointsState> {
    let mut r = Reader::new(bytes);
    let c = Season1PointsState {
        merkle_root: r.arr()?,
        current_epoch: r.u32()?,
        launch_ms: r.u64()?,
        pool_cap: r.u128()?,
        claimed_total: r.u128()?,
        expires_height: r.u64()?,
    };
    r.done().then_some(c)
}

/// Encodes a [`mine_kernel::SpotLadder`] leaf (`kVl`).
pub fn spot_ladder(l: &mine_kernel::SpotLadder) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(l.anchor_price);
    w.u128(l.order_size_base);
    w.u8(l.levels_per_side);
    w.u64(l.refresh_ms);
    w.u64(l.last_refresh_ms);
    w.u128(l.bid_mine_escrow);
    w.u128(l.ask_token_escrow);
    w.u32(l.fee_bps);
    w.count(l.bids.len());
    for rung in &l.bids {
        w.u128(rung.price);
        w.u128(rung.size_base);
        w.u128(rung.escrow_mine);
    }
    w.count(l.asks.len());
    for rung in &l.asks {
        w.u128(rung.price);
        w.u128(rung.size_base);
        w.u128(rung.escrow_mine);
    }
    w.u8(u8::from(l.active));
    w.0
}

/// Decodes a [`mine_kernel::SpotLadder`] leaf (`kVl`).
pub fn read_spot_ladder(bytes: &[u8]) -> Option<mine_kernel::SpotLadder> {
    let mut r = Reader::new(bytes);
    let anchor_price = r.u128()?;
    let order_size_base = r.u128()?;
    let levels_per_side = r.u8()?;
    let refresh_ms = r.u64()?;
    let last_refresh_ms = r.u64()?;
    let bid_mine_escrow = r.u128()?;
    let ask_token_escrow = r.u128()?;
    let fee_bps = r.u32()?;
    let bn = r.count_of(48)?;
    let mut bids = Vec::with_capacity(bn);
    for _ in 0..bn {
        bids.push(mine_kernel::LadderRung {
            price: r.u128()?,
            size_base: r.u128()?,
            escrow_mine: r.u128()?,
        });
    }
    let an = r.count_of(48)?;
    let mut asks = Vec::with_capacity(an);
    for _ in 0..an {
        asks.push(mine_kernel::LadderRung {
            price: r.u128()?,
            size_base: r.u128()?,
            escrow_mine: r.u128()?,
        });
    }
    let active = match r.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    r.done().then_some(mine_kernel::SpotLadder {
        anchor_price,
        order_size_base,
        levels_per_side,
        refresh_ms,
        last_refresh_ms,
        bid_mine_escrow,
        ask_token_escrow,
        fee_bps,
        bids,
        asks,
        active,
    })
}

/// Encodes a [`mine_kernel::MakerQuote`] leaf (`kVq`).
pub fn maker_quote(q: &mine_kernel::MakerQuote) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(q.bid_mine);
    w.u128(q.bid_price);
    w.u128(q.ask_tokens);
    w.u128(q.ask_price);
    w.u64(q.placed_height);
    w.0
}

/// Decodes a [`mine_kernel::MakerQuote`] leaf (`kVq`).
pub fn read_maker_quote(bytes: &[u8]) -> Option<mine_kernel::MakerQuote> {
    let mut r = Reader::new(bytes);
    let q = mine_kernel::MakerQuote {
        bid_mine: r.u128()?,
        bid_price: r.u128()?,
        ask_tokens: r.u128()?,
        ask_price: r.u128()?,
        placed_height: r.u64()?,
    };
    r.done().then_some(q)
}

/// Encodes a [`mine_kernel::MakerScore`] leaf (`kVs`).
pub fn maker_score(s: &mine_kernel::MakerScore) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(s.depth_score_sum);
    w.u32(s.samples);
    w.u128(s.maker_volume);
    w.0
}

/// Decodes a [`mine_kernel::MakerScore`] leaf (`kVs`).
pub fn read_maker_score(bytes: &[u8]) -> Option<mine_kernel::MakerScore> {
    let mut r = Reader::new(bytes);
    let s = mine_kernel::MakerScore {
        depth_score_sum: r.u128()?,
        samples: r.u32()?,
        maker_volume: r.u128()?,
    };
    r.done().then_some(s)
}

/// Encodes `State::ndf_guard` (`kVn`).
pub fn ndf_guard(g: &mine_kernel::NdfVwapGuard) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(u8::from(g.use_spot_vwap));
    w.u128(g.daily_volume_floor_mine);
    w.u32(g.oi_cap_bps);
    w.u32(g.trailing_window_days);
    w.u128(g.day_eligible_units);
    w.u128(g.day_eligible_mine);
    w.u128(g.day_excluded_mine);
    w.count(g.trailing_daily_volumes.len());
    for &v in &g.trailing_daily_volumes {
        w.u128(v);
    }
    w.u64(g.dropped_days);
    w.count(g.contracted_makers.len());
    for a in &g.contracted_makers {
        w.fixed(&a.0);
    }
    w.0
}

/// Decodes `State::ndf_guard` (`kVn`).
pub fn read_ndf_guard(bytes: &[u8]) -> Option<mine_kernel::NdfVwapGuard> {
    let mut r = Reader::new(bytes);
    let use_spot_vwap = match r.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let daily_volume_floor_mine = r.u128()?;
    let oi_cap_bps = r.u32()?;
    let trailing_window_days = r.u32()?;
    let day_eligible_units = r.u128()?;
    let day_eligible_mine = r.u128()?;
    let day_excluded_mine = r.u128()?;
    let vn = r.count_of(16)?;
    let mut trailing_daily_volumes = Vec::with_capacity(vn);
    for _ in 0..vn {
        trailing_daily_volumes.push(r.u128()?);
    }
    let dropped_days = r.u64()?;
    let cn = r.count_of(32)?;
    let mut contracted_makers = std::collections::BTreeSet::new();
    for _ in 0..cn {
        contracted_makers.insert(AccountId(r.arr()?));
    }
    r.done().then_some(mine_kernel::NdfVwapGuard {
        use_spot_vwap,
        daily_volume_floor_mine,
        oi_cap_bps,
        trailing_window_days,
        day_eligible_units,
        day_eligible_mine,
        day_excluded_mine,
        trailing_daily_volumes,
        dropped_days,
        contracted_makers,
    })
}

/// Encodes an [`mine_kernel::OddsMarket`] leaf (`kDm`).
pub fn odds_market(m: &mine_kernel::OddsMarket) -> Vec<u8> {
    let mut w = Writer::default();
    w.u32(m.id);
    odds_source(&mut w, &m.source);
    w.u64(m.opened_height);
    w.u64(m.trade_until_height);
    w.u64(m.resolve_by_height);
    w.u32(m.taker_fee_bps);
    w.u128(m.collateral_escrow);
    w.u128(m.open_interest);
    w.u128(m.volume_mine);
    w.u64(m.next_order_id);
    w.u128(m.vault_yes);
    w.u128(m.vault_no);
    w.u128(m.vault_cost_basis);
    match m.resolution {
        None => w.u8(0),
        Some(res) => {
            w.u8(1);
            odds_resolution(&mut w, res);
        }
    }
    w.u64(m.resolved_height);
    w.0
}

/// Decodes an [`mine_kernel::OddsMarket`] leaf (`kDm`).
pub fn read_odds_market(bytes: &[u8]) -> Option<mine_kernel::OddsMarket> {
    let mut r = Reader::new(bytes);
    let id = r.u32()?;
    let source = read_odds_source(&mut r)?;
    let opened_height = r.u64()?;
    let trade_until_height = r.u64()?;
    let resolve_by_height = r.u64()?;
    let taker_fee_bps = r.u32()?;
    let collateral_escrow = r.u128()?;
    let open_interest = r.u128()?;
    let volume_mine = r.u128()?;
    let next_order_id = r.u64()?;
    let vault_yes = r.u128()?;
    let vault_no = r.u128()?;
    let vault_cost_basis = r.u128()?;
    let resolution = match r.u8()? {
        0 => None,
        1 => Some(read_odds_resolution(&mut r)?),
        _ => return None,
    };
    let resolved_height = r.u64()?;
    r.done().then_some(mine_kernel::OddsMarket {
        id,
        source,
        opened_height,
        trade_until_height,
        resolve_by_height,
        taker_fee_bps,
        collateral_escrow,
        open_interest,
        volume_mine,
        next_order_id,
        vault_yes,
        vault_no,
        vault_cost_basis,
        resolution,
        resolved_height,
    })
}

/// Encodes an [`mine_kernel::OddsOrder`] leaf (`kDo`).
pub fn odds_order(o: &mine_kernel::OddsOrder) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(o.id);
    w.u32(o.market_id);
    match o.owner {
        mine_kernel::OddsOrderOwner::Account(a) => {
            w.u8(0);
            w.fixed(&a.0);
        }
        mine_kernel::OddsOrderOwner::Vault => w.u8(1),
    }
    odds_side(&mut w, o.side);
    odds_outcome(&mut w, o.outcome);
    w.u32(o.price_bps);
    w.u128(o.remaining_shares);
    w.u128(o.escrowed_mine);
    w.u64(o.placed_height);
    w.0
}

/// Decodes an [`mine_kernel::OddsOrder`] leaf (`kDo`).
pub fn read_odds_order(bytes: &[u8]) -> Option<mine_kernel::OddsOrder> {
    let mut r = Reader::new(bytes);
    let id = r.u64()?;
    let market_id = r.u32()?;
    let owner = match r.u8()? {
        0 => mine_kernel::OddsOrderOwner::Account(AccountId(r.arr()?)),
        1 => mine_kernel::OddsOrderOwner::Vault,
        _ => return None,
    };
    let side = read_odds_side(&mut r)?;
    let outcome = read_odds_outcome(&mut r)?;
    let price_bps = r.u32()?;
    let remaining_shares = r.u128()?;
    let escrowed_mine = r.u128()?;
    let placed_height = r.u64()?;
    r.done().then_some(mine_kernel::OddsOrder {
        id,
        market_id,
        owner,
        side,
        outcome,
        price_bps,
        remaining_shares,
        escrowed_mine,
        placed_height,
    })
}

/// Encodes an [`mine_kernel::OddsPosition`] leaf (`kDp`).
pub fn odds_position(p: &mine_kernel::OddsPosition) -> Vec<u8> {
    let mut w = Writer::default();
    w.u128(p.yes_shares);
    w.u128(p.no_shares);
    w.0
}

/// Decodes an [`mine_kernel::OddsPosition`] leaf (`kDp`).
pub fn read_odds_position(bytes: &[u8]) -> Option<mine_kernel::OddsPosition> {
    let mut r = Reader::new(bytes);
    let p = mine_kernel::OddsPosition {
        yes_shares: r.u128()?,
        no_shares: r.u128()?,
    };
    r.done().then_some(p)
}

/// Encodes a [`mine_kernel::OddsSeason`] leaf (`kDs`).
pub fn odds_season(s: &mine_kernel::OddsSeason) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(s.team_a_score);
    w.u64(s.team_b_score);
    w.u64(s.updated_height);
    w.u8(u8::from(s.finalized));
    w.0
}

/// Decodes an [`mine_kernel::OddsSeason`] leaf (`kDs`).
pub fn read_odds_season(bytes: &[u8]) -> Option<mine_kernel::OddsSeason> {
    let mut r = Reader::new(bytes);
    let s = mine_kernel::OddsSeason {
        team_a_score: r.u64()?,
        team_b_score: r.u64()?,
        updated_height: r.u64()?,
        finalized: match r.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    r.done().then_some(s)
}

/// Encodes a [`mine_kernel::DropGraduation`] leaf (`kGr`).
pub fn drop_graduation(g: &mine_kernel::DropGraduation) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(g.stage.tag());
    w.u128(g.base_f_trigger);
    w.u128(g.current_f_trigger);
    w.u128(g.auction_budget);
    w.u128(g.cum_net_fees);
    w.u128(g.grad_escrow_mine);
    w.u16(g.grad_escrow_bps_rem);
    w.u16(g.ve_mine_bps_rem);
    w.u64(g.commit_end_epoch);
    w.u64(g.reveal_end_epoch);
    w.u64(g.commit_epochs);
    w.u64(g.reveal_epochs);
    w.u128(g.p_min);
    w.u128(g.p_max);
    w.u32(g.k_min);
    w.u16(g.hhi_max_bps);
    w.u16(g.max_award_bps);
    w.u16(g.fill_min_bps);
    w.u16(g.unrevealed_slash_bps);
    w.u16(g.rollover_step_bps);
    w.u32(g.commit_count);
    w.u128(g.escrowed_drop);
    w.u128(g.burned_drop);
    w.u32(g.rollover_count);
    w.u128(g.clearing_price);
    w.u128(g.cleared_tokens);
    w.u128(g.cleared_mine);
    w.0
}

/// Decodes a [`mine_kernel::DropGraduation`] leaf (`kGr`).
pub fn read_drop_graduation(bytes: &[u8]) -> Option<mine_kernel::DropGraduation> {
    let mut r = Reader::new(bytes);
    let g = mine_kernel::DropGraduation {
        stage: mine_kernel::GradStage::from_tag(r.u8()?)?,
        base_f_trigger: r.u128()?,
        current_f_trigger: r.u128()?,
        auction_budget: r.u128()?,
        cum_net_fees: r.u128()?,
        grad_escrow_mine: r.u128()?,
        grad_escrow_bps_rem: r.u16()?,
        ve_mine_bps_rem: r.u16()?,
        commit_end_epoch: r.u64()?,
        reveal_end_epoch: r.u64()?,
        commit_epochs: r.u64()?,
        reveal_epochs: r.u64()?,
        p_min: r.u128()?,
        p_max: r.u128()?,
        k_min: r.u32()?,
        hhi_max_bps: r.u16()?,
        max_award_bps: r.u16()?,
        fill_min_bps: r.u16()?,
        unrevealed_slash_bps: r.u16()?,
        rollover_step_bps: r.u16()?,
        commit_count: r.u32()?,
        escrowed_drop: r.u128()?,
        burned_drop: r.u128()?,
        rollover_count: r.u32()?,
        clearing_price: r.u128()?,
        cleared_tokens: r.u128()?,
        cleared_mine: r.u128()?,
    };
    r.done().then_some(g)
}

/// Encodes a [`mine_kernel::GradCommit`] leaf (`kGc`).
pub fn grad_commit(c: &mine_kernel::GradCommit) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&c.commit_hash);
    w.u128(c.locked_qty);
    w.bool(c.revealed);
    w.u128(c.ask_price);
    w.u128(c.bond_mine);
    w.0
}

/// Decodes a [`mine_kernel::GradCommit`] leaf (`kGc`).
pub fn read_grad_commit(bytes: &[u8]) -> Option<mine_kernel::GradCommit> {
    let mut r = Reader::new(bytes);
    let c = mine_kernel::GradCommit {
        commit_hash: r.arr()?,
        locked_qty: r.u128()?,
        revealed: r.bool()?,
        ask_price: r.u128()?,
        bond_mine: if r.done() { 0 } else { r.u128()? },
    };
    r.done().then_some(c)
}

/// Encodes a [`mine_kernel::TickerKey`] inline (1-byte len + 8-byte canonical payload).
pub fn ticker_key(w: &mut Writer, t: mine_kernel::TickerKey) {
    w.u8(t.len);
    w.fixed(&t.bytes);
}

/// Decodes a [`mine_kernel::TickerKey`] inline.
pub fn read_ticker_key(r: &mut Reader<'_>) -> Option<mine_kernel::TickerKey> {
    let len = r.u8()?;
    let bytes: [u8; 8] = r.arr()?;
    mine_kernel::TickerKey::from_raw(len, bytes)
}

/// Encodes a [`mine_kernel::MemeAuction`] leaf (`kMa`).
pub fn meme_auction(a: &mine_kernel::MemeAuction) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&a.opener.0);
    w.fixed(&a.high_bidder.0);
    w.u128(a.high_bid);
    w.u64(a.opened_ms);
    w.u64(a.close_ms);
    w.u32(a.bid_count);
    w.0
}

/// Decodes a [`mine_kernel::MemeAuction`] leaf (`kMa`).
pub fn read_meme_auction(bytes: &[u8]) -> Option<mine_kernel::MemeAuction> {
    let mut r = Reader::new(bytes);
    let a = mine_kernel::MemeAuction {
        opener: AccountId(r.arr()?),
        high_bidder: AccountId(r.arr()?),
        high_bid: r.u128()?,
        opened_ms: r.u64()?,
        close_ms: r.u64()?,
        bid_count: r.u32()?,
    };
    r.done().then_some(a)
}

/// Encodes a [`mine_kernel::TickerMarket`] leaf (`kMt`).
pub fn meme_ticker(m: &mine_kernel::TickerMarket) -> Vec<u8> {
    let mut w = Writer::default();
    w.fixed(&m.winner.0);
    w.u128(m.winning_bid);
    w.u64(m.opens_at);
    w.u128(m.curve.mine_reserve);
    w.u128(m.curve.meme_supply);
    w.u128(m.product_fees);
    w.u128(m.mine_fees);
    match m.last_trade {
        None => w.u8(0),
        Some(t) => {
            w.u8(1);
            side(&mut w, t.side);
            w.u64(t.height);
            w.u128(t.mine);
            w.u128(t.meme);
        }
    }
    w.0
}

/// Decodes a [`mine_kernel::TickerMarket`] leaf (`kMt`).
pub fn read_meme_ticker(bytes: &[u8]) -> Option<mine_kernel::TickerMarket> {
    use mine_kernel::meme_curve::{Curve, TickerMarket, Trade};
    let mut r = Reader::new(bytes);
    let winner = AccountId(r.arr()?);
    let winning_bid = r.u128()?;
    let opens_at = r.u64()?;
    let curve = Curve {
        mine_reserve: r.u128()?,
        meme_supply: r.u128()?,
    };
    let product_fees = r.u128()?;
    let mine_fees = r.u128()?;
    let last_trade = match r.u8()? {
        0 => None,
        1 => Some(Trade {
            side: read_side(&mut r)?,
            height: r.u64()?,
            mine: r.u128()?,
            meme: r.u128()?,
        }),
        _ => return None,
    };
    r.done().then_some(TickerMarket {
        winner,
        winning_bid,
        opens_at,
        curve,
        product_fees,
        mine_fees,
        last_trade,
    })
}
