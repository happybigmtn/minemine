//! From the mining layer's results to the kernel's inputs.
//!
//! The mining crate (`chain/mining`, `docs/build/MINING.md`) decides who did the work: a piece
//! for every minute, one claim an hour, the lot drawn from the hour's beacon, the picked pieces
//! proven. The kernel decides what that is worth: it takes a list of accounts for each minute
//! (`Item::Minute`) and, once, the accounts whose check was accepted for the hour
//! (`Item::Check`) (`docs/build/KERNEL.md`, section 12). [`Feed`] is the join: it holds the
//! mining crate's state machine, is told of every block and given every claim, check and
//! beacon, and returns the calls that carry the results to the kernel.
//!
//! **When a minute's list is fixed.** When the claims of its hour close, which is the close of
//! the following hour: until then a device may still do a piece it missed and claim again
//! (MINING.md 4.2; decision 55). So a share lands between one and two hours after its minute,
//! and is provisional for about an hour more, until the hour's check. Decision 68 would have
//! it land at the minute's close; that needs a claim a minute, which the mining layer does not
//! have.
//!
//! **What is stubbed.** The feed runs beside the chain, in a seated operator's process, and the
//! chain takes that operator's word: `Call::Minute` and `Call::Check` are signed by it and the
//! other validators do not check the claims, the lot or the proofs behind them. In the design
//! every validator runs the mining layer inside the block's execution, with claims, checks and
//! the beacon as transactions and the mining state under the state root. Nothing here stands in
//! the way of that: the calls then go, and the same two items are made by execution itself.
use crate::types::{Call, Key};
use draupnir_mining::{
    claim::{Check, Claim},
    entropy::vdf::Elem,
    lane::Room,
    params::Params,
    state::{Effect, Mining, MiningError},
};
use mine_core::Hash;
use mine_kernel::{AccountId, HourCheck, MinuteShares};
use std::collections::{BTreeMap, BTreeSet};

/// The mining layer beside a chain, and the calls its results become.
pub struct Feed {
    mining: Mining,
    /// The accounts with a claim standing for each hour whose claims are open.
    claimed: BTreeMap<u64, BTreeSet<Key>>,
}

impl Feed {
    /// The mining layer of a chain, from its parameters: the chain's id and the kernel's
    /// genesis time, so that the mining layer's hours are the kernel's epochs.
    pub fn new(params: Params) -> Feed {
        Feed {
            mining: Mining::new(params),
            claimed: BTreeMap::new(),
        }
    }

    /// The mining layer's state: what a gateway reads a minute's input, a claim's lot and the
    /// beacon that is due from.
    pub fn mining(&self) -> &Mining {
        &self.mining
    }

    /// A block of the chain: its time and the newest seed it carries. Returns the calls to send.
    pub fn block(&mut self, time_ms: u64, seed: &Hash) -> Result<Vec<Call>, MiningError> {
        let effects = self.mining.begin_block(time_ms, seed)?;
        Ok(self.calls(effects))
    }

    /// An account's claim for an hour.
    pub fn claim(&mut self, account: &Key, claim: &Claim) -> Result<Room, MiningError> {
        let room = self.mining.claim(account, claim)?;
        self.claimed.entry(claim.hour).or_default().insert(*account);
        Ok(room)
    }

    /// The proofs of the pieces an account's lot picked.
    pub fn check(&mut self, account: &Key, check: &Check) -> Result<(), MiningError> {
        self.mining.check(account, check)
    }

    /// The beacon that is due. Returns the calls to send, if an hour was credited with it.
    pub fn beacon(
        &mut self,
        hour: u64,
        output: &Elem,
        proof: &Elem,
    ) -> Result<Vec<Call>, MiningError> {
        let effects = self.mining.post_beacon(hour, output, proof)?;
        Ok(self.calls(effects))
    }

    fn calls(&mut self, effects: Vec<Effect>) -> Vec<Call> {
        let mut calls = Vec::new();
        for effect in effects {
            match effect {
                // The hour's claims are closed: each minute's list is now what it will be.
                Effect::ClaimsClosed { hour, .. } => {
                    let accounts = self.claimed.remove(&hour).unwrap_or_default();
                    let marks: Vec<(Key, u64)> = accounts
                        .iter()
                        .filter_map(|a| Some((*a, self.mining.claim_of(hour, a)?.marks)))
                        .collect();
                    for minute in 0..60u8 {
                        let accounts: Vec<AccountId> = marks
                            .iter()
                            .filter(|(_, marks)| marks >> minute & 1 == 1)
                            .map(|(a, _)| AccountId(*a))
                            .collect();
                        if !accounts.is_empty() {
                            calls.push(Call::Minute(MinuteShares {
                                epoch: hour,
                                minute,
                                accounts,
                            }));
                        }
                    }
                }
                // The hour is settled: the accounts credited are those whose check passed. An
                // hour nobody passed is sent too, so that the kernel makes it final.
                Effect::Credited { hour, credits, .. } => {
                    calls.push(Call::Check(HourCheck {
                        epoch: hour,
                        passed: credits.into_iter().map(|(a, _)| AccountId(a)).collect(),
                    }));
                }
                Effect::BeaconDue { .. } | Effect::BeaconLanded { .. } => {}
            }
        }
        calls
    }
}
