//! Canonical transaction and certified leaf encoding for MINE custody.

use crate::codec::{Reader, Writer};
use mine_kernel::custody::{
    Action, Call, Config, Custody, Policy, Proposal, ProposalId, Quorum, Slot,
};
use mine_kernel::{AccountId, AssetId};

fn keys(r: &mut Reader<'_>, max: u8) -> Option<Vec<AccountId>> {
    let n = r.u8()?;
    if n > max {
        return None;
    }
    (0..n).map(|_| Some(AccountId(r.arr()?))).collect()
}

fn quorum(r: &mut Reader<'_>) -> Option<Quorum> {
    Some(Quorum {
        threshold: r.u8()?,
        signers: keys(r, 16)?,
    })
}

fn config(r: &mut Reader<'_>) -> Option<Config> {
    Some(Config {
        salt: r.arr()?,
        main: quorum(r)?,
        policy: Policy {
            timelock: if r.bool()? {
                Some((r.u128()?, r.u64()?))
            } else {
                None
            },
            epoch_limit: if r.bool()? { Some(r.u128()?) } else { None },
            day_limit_bps: if r.bool()? { Some(r.u16()?) } else { None },
            destinations: keys(r, 64)?,
            guardians: if r.bool()? { Some(quorum(r)?) } else { None },
        },
    })
}

/// Reads one exact configuration from ceremony or external custody software.
pub fn read_config(bytes: &[u8]) -> Option<Config> {
    let mut r = Reader::new(bytes);
    let config = config(&mut r)?;
    r.done().then_some(config)
}

fn action(r: &mut Reader<'_>) -> Option<Action> {
    Some(match r.u8()? {
        0 => Action::Transfer {
            asset: AssetId(r.u32()?),
            to: AccountId(r.arr()?),
            amount: r.u128()?,
        },
        1 => Action::Rotate(quorum(r)?),
        2 => Action::Stake {
            asset: AssetId(r.u32()?),
            amount: r.u128()?,
            months: r.u8()?,
        },
        3 => Action::Unstake {
            asset: AssetId(r.u32()?),
            amount: r.u128()?,
        },
        4 => Action::ClaimFees {
            asset: AssetId(r.u32()?),
        },
        _ => return None,
    })
}

fn slot(r: &mut Reader<'_>) -> Option<Slot> {
    match r.u8()? {
        0 => Some(Slot::Main),
        1 => Some(Slot::Recovery),
        _ => None,
    }
}

fn coordinates(w: &mut Writer, account: AccountId, slot: Slot, nonce: u64) {
    w.fixed(&account.0);
    w.u8(slot as u8);
    w.u64(nonce);
}

pub(crate) fn custody_call(w: &mut Writer, call: &Call) {
    match call {
        Call::Create(c) => {
            w.u8(0);
            w.fixed(&c.bytes());
        }
        Call::Propose {
            account,
            slot,
            nonce,
            expires_ms,
            action,
        } => {
            w.u8(1);
            coordinates(w, *account, *slot, *nonce);
            w.u64(*expires_ms);
            w.fixed(&action.bytes());
        }
        Call::Approve(id) | Call::Execute(id) | Call::Cancel(id) | Call::WithdrawApproval(id) => {
            w.u8(match call {
                Call::Approve(_) => 2,
                Call::Execute(_) => 3,
                Call::Cancel(_) => 4,
                Call::WithdrawApproval(_) => 5,
                _ => unreachable!(),
            });
            coordinates(w, id.account, id.slot, id.nonce);
            w.fixed(&id.digest);
        }
    }
}

pub(crate) fn read_custody_call(r: &mut Reader<'_>) -> Option<Call> {
    let tag = r.u8()?;
    Some(match tag {
        0 => Call::Create(config(r)?),
        1 => Call::Propose {
            account: AccountId(r.arr()?),
            slot: slot(r)?,
            nonce: r.u64()?,
            expires_ms: r.u64()?,
            action: action(r)?,
        },
        2..=5 => {
            let id = ProposalId {
                account: AccountId(r.arr()?),
                slot: slot(r)?,
                nonce: r.u64()?,
                digest: r.arr()?,
            };
            match tag {
                2 => Call::Approve(id),
                3 => Call::Execute(id),
                4 => Call::Cancel(id),
                _ => Call::WithdrawApproval(id),
            }
        }
        _ => return None,
    })
}

/// Writes a version 1 custody leaf.
pub fn custody(vault: &Custody) -> Vec<u8> {
    let mut w = Writer::default();
    w.u8(1);
    w.fixed(&vault.config.bytes());
    w.u64(vault.next_nonce);
    w.u64(vault.spend_epoch);
    w.u128(vault.spent);
    w.u64(vault.spend_day);
    w.u128(vault.day_spent);
    for pending in &vault.proposals {
        w.bool(pending.is_some());
        if let Some(p) = pending {
            w.u64(p.nonce);
            w.u64(p.expires_ms);
            w.fixed(&p.action.bytes());
            w.u16(p.approvals);
            w.u16(p.cancellations);
            w.bool(p.ready_ms.is_some());
            if let Some(at) = p.ready_ms {
                w.u64(at);
            }
        }
    }
    w.0
}

fn read_pending(r: &mut Reader<'_>) -> Option<Option<Proposal>> {
    if !r.bool()? {
        return Some(None);
    }
    Some(Some(Proposal {
        nonce: r.u64()?,
        expires_ms: r.u64()?,
        action: action(r)?,
        approvals: r.u16()?,
        cancellations: r.u16()?,
        ready_ms: if r.bool()? { Some(r.u64()?) } else { None },
    }))
}

/// Reads a version 1 custody leaf after the caller verifies its state proof.
pub fn read_custody(leaf: &[u8]) -> Option<Custody> {
    let mut r = Reader::new(leaf);
    if r.u8()? != 1 {
        return None;
    }
    let vault = Custody {
        config: config(&mut r)?,
        next_nonce: r.u64()?,
        spend_epoch: r.u64()?,
        spent: r.u128()?,
        spend_day: r.u64()?,
        day_spent: r.u128()?,
        proposals: [read_pending(&mut r)?, read_pending(&mut r)?],
    };
    r.done().then_some(vault)
}
