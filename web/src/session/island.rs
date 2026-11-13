//! The island's market and the account's stake, for a session: what the page needs to trade
//! and to stake, held to the same rule as a table. A swap, a stake and a notice to unstake are
//! signed here; the pool, the bank, the supply and the stake are read from leaves proven under
//! a certified root; and whether the chain carried a swap or a stake out is decided from what
//! those leaves show moved, not from a gateway's receipt.
//!
//! The market's leaves are watched only while the page asks for them ([`Session::market`]) and
//! no buy-in waits for a seat: a subscription has four leaves, and a waiting buy-in needs three.
use super::{AccountHead, Checked, Session, Signed};
use mine_core::Json;
use mine_kernel::{num::part, rules::quote, Asset, Stake, TxBody};
use mine_node::{
    exec::{globals_key, stake_key},
    kcodec::{self, Market},
    types::Call,
};

/// What the session keeps of the island between blocks.
#[derive(Clone, Copy, Debug, Default)]
pub struct Island {
    /// Whether the page asked for the market's leaves.
    on: bool,
    /// The swap fee, from the rules the anchor names.
    pub(super) fee_bps: Option<u32>,
    /// The market as last proven.
    market: Option<Market>,
    /// The account's stake as last proven, with the height. No leaf is a stake of nothing.
    stake: Option<(u64, Stake)>,
}

/// What a lone swap would receive at the pool as last proven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    /// The fee, in the asset sold.
    pub fee: u128,
    /// What the swap receives if it is the block's only one.
    pub out: u128,
    /// The height the pool was proven at.
    pub height: u64,
}

fn dec(v: u128) -> Json {
    Json::from(v.to_string())
}

fn market_json(m: &Market) -> Json {
    Json::obj([
        ("height", Json::Int(m.height as i64)),
        ("timeMs", Json::Int(m.time_ms as i64)),
        ("epoch", Json::Int(m.epoch as i64)),
        ("day", Json::Int(m.day as i64)),
        ("genesis", dec(m.genesis)),
        ("mined", dec(m.mined)),
        ("treasuryCredit", dec(m.treasury_credit)),
        ("burned", dec(m.burned)),
        ("unchecked", dec(m.unchecked)),
        ("owed", dec(m.owed)),
        ("embers", dec(m.embers)),
        ("embersDestroyed", dec(m.embers_destroyed)),
        ("stakingOpen", Json::Bool(m.staking_open)),
        ("poolEmbers", dec(m.pool_embers)),
        ("poolMine", dec(m.pool_mine)),
        ("bankEmbers", dec(m.bank_embers)),
        ("bankMine", dec(m.bank_mine)),
        ("bankBusy", Json::Bool(m.bank_busy)),
        ("bankTradedEpoch", Json::Int(m.bank_traded_epoch as i64)),
        ("incentives", dec(m.incentives)),
    ])
}

fn stake_json(s: &Stake) -> Json {
    Json::obj([
        ("staked", dec(s.staked)),
        ("leaving", dec(s.leaving)),
        ("leaveDay", Json::Int(s.leave_day as i64)),
        ("months", Json::Int(i64::from(s.months))),
        ("lockEndDay", Json::Int(s.lock_end_day as i64)),
    ])
}

impl Session {
    /// Ask for the market's leaves with every block, or stop. The page subscribes again after.
    pub fn market(&mut self, on: bool) {
        self.island.on = on;
        if !on {
            // What is kept is only ever compared with the block before: it is stale at once.
            self.island.stake = None;
        }
    }

    /// The leaves of the market to watch now.
    pub(super) fn island_keys(&self) -> Vec<Vec<u8>> {
        if self.island.on && self.entering.is_none() {
            vec![globals_key(), stake_key(&self.address)]
        } else {
            Vec::new()
        }
    }

    /// A swap in the next block's batch: sell `amount`, and take nothing unless it buys at
    /// least `min_out` (GDD 9.8).
    pub fn swap(&mut self, sell: Asset, amount: u128, min_out: u128, nonce: u64) -> Signed {
        let body = TxBody::Swap {
            sell,
            amount,
            min_out,
        };
        self.sign(nonce, Call::Kernel(body), "swap", nonce)
    }

    /// Stake MINE. During incubation a stake has no term (GDD 9.6).
    pub fn stake(&mut self, amount: u128, nonce: u64) -> Signed {
        let body = TxBody::Stake { amount, months: 0 };
        self.sign_owner(nonce, Call::Kernel(body), "stake", nonce)
    }

    /// Give notice to withdraw part of the stake.
    pub fn unstake(&mut self, amount: u128, nonce: u64) -> Signed {
        let body = TxBody::Unstake { amount };
        self.sign_owner(nonce, Call::Kernel(body), "unstake", nonce)
    }

    /// What a swap of `amount` would receive if it were its block's only one, by the kernel's
    /// own arithmetic on the pool as last proven. None before a pool is proven or the rules
    /// are checked. Another swap in the same block changes the price for both.
    pub fn quote(&self, sell: Asset, amount: u128) -> Option<Quote> {
        let m = self.island.market?;
        let fee = part(amount, self.island.fee_bps?);
        let net = amount - fee;
        let (x1, y1) = match sell {
            Asset::Mine => (m.pool_embers, m.pool_mine.checked_add(net)?),
            Asset::Ember => (m.pool_embers.checked_add(net)?, m.pool_mine),
        };
        Some(Quote {
            fee,
            out: quote(sell, net, x1, y1),
            height: m.height,
        })
    }

    /// The stake as proven at `height`, if it was.
    pub(super) fn island_stake_at(&self, height: u64) -> Option<Stake> {
        self.island
            .stake
            .filter(|(h, _)| *h == height)
            .map(|(_, s)| s)
    }

    /// Read the market's leaves a block message proves. Returns the stake as it was proven in
    /// the block before this one, for the verdicts.
    pub(super) fn island_check(
        &mut self,
        height: u64,
        message: &Json,
        out: &mut Checked,
    ) -> Option<Stake> {
        let before = self
            .island
            .stake
            .filter(|(h, _)| h + 1 == height)
            .map(|(_, s)| s);
        let mut said = Vec::new();
        match self.watched(height, &globals_key(), message) {
            Some(Ok(Some(leaf))) => match kcodec::read_market(&leaf) {
                // The leaf carries its own height: one proven under this root is this block's.
                Some(m) if m.height == height => {
                    self.island.market = Some(m);
                    said.push(("market", market_json(&m)));
                }
                _ => out.faults.push("the market's leaf does not read".into()),
            },
            Some(Ok(None)) => out.faults.push("the market's leaf is absent".into()),
            Some(Err(())) => out.faults.push("the market's proof does not hold".into()),
            None => {}
        }
        match self.watched(height, &stake_key(&self.address), message) {
            Some(Ok(leaf)) => match leaf.as_deref().map(kcodec::read_stake) {
                None => self.island.stake = Some((height, Stake::default())),
                Some(Some(stake)) => self.island.stake = Some((height, stake)),
                Some(None) => out.faults.push("the stake's leaf does not read".into()),
            },
            Some(Err(())) => out.faults.push("the stake's proof does not hold".into()),
            None => {}
        }
        if let Some((_, stake)) = self.island.stake.filter(|(h, _)| *h == height) {
            said.push(("stake", stake_json(&stake)));
        }
        if !said.is_empty() {
            out.island = Some(Json::obj(said));
        }
        before
    }
}

/// How a swap, a stake or a notice to unstake fared, from proven state: the account and the
/// stake as proven in the block before and in this one. It is decided only when the
/// transaction is this account's only one in the block, so that nothing else the account
/// asked for moved the same balances; when it cannot be decided, the gateway's receipt is
/// passed on, marked as not proven.
///
/// - A swap was carried out if what it sold fell by exactly the amount and what it bought rose
///   by at least its least. It was not if neither balance moved: refused, or its least not met.
/// - A stake was made if the stake rose by exactly the amount; a notice was given if the stake
///   fell and what is leaving rose by exactly the amount. Neither moved: refused.
pub(super) fn verdict(
    body: &TxBody,
    alone: bool,
    account: Option<(AccountHead, AccountHead)>,
    stake: Option<(Stake, Stake)>,
    said: Option<bool>,
) -> (&'static str, Option<bool>, bool) {
    match *body {
        TxBody::Swap {
            sell,
            amount,
            min_out,
        } => {
            let moved = account.filter(|_| alone).and_then(|(a, b)| {
                let (sold, bought) = match sell {
                    Asset::Mine => ((a.mine, b.mine), (a.embers, b.embers)),
                    Asset::Ember => ((a.embers, b.embers), (a.mine, b.mine)),
                };
                let got = bought.1.checked_sub(bought.0)?;
                if sold.0.checked_sub(sold.1) == Some(amount) && got > 0 && got >= min_out {
                    Some(true)
                } else if sold.0 == sold.1 && got == 0 {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("swap", Some(ok), true),
                None => ("swap", said, false),
            }
        }
        TxBody::Stake { amount, .. } => {
            let moved = stake.filter(|_| alone).and_then(|(a, b)| {
                if b.staked.checked_sub(a.staked) == Some(amount) {
                    Some(true)
                } else if a == b {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("stake", Some(ok), true),
                None => ("stake", said, false),
            }
        }
        TxBody::Unstake { amount } => {
            let moved = stake.filter(|_| alone).and_then(|(a, b)| {
                if a.staked.checked_sub(b.staked) == Some(amount)
                    && b.leaving.checked_sub(a.leaving) == Some(amount)
                {
                    Some(true)
                } else if a == b {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("unstake", Some(ok), true),
                None => ("unstake", said, false),
            }
        }
        // A transfer of MINE, a tip among them, was carried out if the account's ordinary MINE
        // fell by exactly the amount, and was not if it did not move.
        TxBody::Transfer {
            asset: Asset::Mine,
            amount,
            ..
        } => {
            let moved = account.filter(|_| alone).and_then(|(a, b)| {
                if a.mine.checked_sub(b.mine) == Some(amount) {
                    Some(true)
                } else if a.mine == b.mine {
                    Some(false)
                } else {
                    None
                }
            });
            match moved {
                Some(ok) => ("transfer", Some(ok), true),
                None => ("transfer", said, false),
            }
        }
        // A session key's authorisation and revocation move no balance: how they fared is the
        // gateway's receipt, and the account's keys leaf is where it is read from proven state.
        TxBody::Authorise { .. } => ("authorise", said, false),
        TxBody::RevokeKey { .. } => ("revoke", said, false),
        _ => ("transfer", said, false),
    }
}
