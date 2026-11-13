//! Mining as state of the chain (`docs/build/MINING-CHAIN.md`).
//!
//! The kernel takes two inputs that create MINE: a minute's list of the accounts that did its
//! piece of work (`Item::Minute`) and, for an hour, the accounts whose check passed
//! (`Item::Check`). Neither is a transaction. Both are made here, by the execution of a block,
//! from state every validator holds under the state root, so that every validator recomputes
//! them and none can assert them:
//!
//! - **A claim** is a transaction in the mining lane: an account, a minute, and a commitment
//!   to the result of that minute's piece. It is taken while the minute is open, once an
//!   account a minute, inside the lane's room.
//! - **A minute's list** is fixed by its closing block, the first block whose time is at
//!   least the grace after the minute's end: the accounts whose claim was in an earlier
//!   block, in account order. [`Mining::begin`] hands it to the kernel before the block's
//!   transactions.
//! - **The hour's beacon** is one delay on the root of the hour's claims, the beacon before
//!   it and the seed of the block that closed them. It lands as a transaction that carries
//!   the delay's result and proof, and is checked against the seed in the state.
//! - **The lot** is drawn from that beacon: a few of each account's claimed minutes.
//! - **An answer** is a transaction with the results of the picked minutes and their proofs.
//!   Each result is held to the commitment in the state and to the piece's input.
//! - **The hour's check** is made when the kernel's time for it has come and the answers
//!   have had their time: the accounts with an accepted answer, in account order.
//! - **A first check** is a new account's: the result of the first minute it claimed and the
//!   delay's proof of it, accepted once that minute's list is fixed. Execution hands the
//!   kernel `Item::FirstCheck`, which lands the account's waiting share (decision 138).
//!
//! The rules of the lot, the commitment and the proof are the mining crate's
//! (`draupnir_mining::minute`); the delay is `draupnir_entropy`'s. Nothing here reads a clock
//! or draws a number that is not the chain's.
use crate::{
    codec::{Reader, Writer},
    describe::NodeRules,
    exec::Chain,
    types::{Call, Key},
};
use draupnir_mining::{
    entropy::beacon::{self, BeaconInput},
    entropy::vdf::{Elem, DEFAULT_PROOF_MEMORY},
    minute::{self, Proven},
    piece,
};
use mine_core::Hash;
use mine_kernel::{AccountId, HourCheck, Item, MinuteShares, Params, FIRST_CHECK_MINUTES};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    sync::Arc,
};

/// An hour's claims are kept in this many maps, by the first twelve bits of the account, so
/// that a block's copy of the state shares every map the block does not write to.
const BUCKETS: usize = 4096;
/// The most minutes whose lists one block fixes. More than one is due only after a stall.
const MINUTES_A_BLOCK: usize = 2;
/// The most accounts' claims of a finished hour one block removes from the state.
const PRUNED_A_BLOCK: usize = 512;

/// Minutes and hours, counted from the kernel's genesis by the kernel's own periods, so that
/// a mining hour is a kernel epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    genesis_ms: u64,
    hour_ms: u64,
    minute_ms: u64,
    /// Minutes in an hour.
    pub minutes: u64,
    /// Hours after an hour before the kernel takes its check.
    pub credit_after: u64,
}

impl Clock {
    /// The clock of a chain with these parameters.
    pub fn of(p: &Params) -> Clock {
        let minutes = (p.minutes as u64).max(1);
        Clock {
            genesis_ms: p.genesis_ms,
            hour_ms: p.epoch_ms.max(1),
            minute_ms: (p.epoch_ms / minutes).max(1),
            minutes,
            credit_after: p.credit_after_epochs,
        }
    }

    /// The hour a time falls in.
    pub fn hour_at(&self, time_ms: u64) -> u64 {
        time_ms.saturating_sub(self.genesis_ms) / self.hour_ms
    }

    /// The minute a time falls in, counted from genesis: the hour's first minute plus the
    /// minute of the hour. An hour whose length does not divide leaves the rest to its last.
    pub fn minute_at(&self, time_ms: u64) -> u64 {
        let since = time_ms.saturating_sub(self.genesis_ms);
        let within = (since % self.hour_ms / self.minute_ms).min(self.minutes - 1);
        since / self.hour_ms * self.minutes + within
    }

    /// The hour a minute belongs to.
    pub fn hour_of(&self, minute: u64) -> u64 {
        minute / self.minutes
    }

    /// A minute's place in its hour.
    pub fn in_hour(&self, minute: u64) -> u8 {
        (minute % self.minutes) as u8
    }

    /// The time a minute ends: the next minute's first millisecond.
    pub fn end_of(&self, minute: u64) -> u64 {
        let (hour, within) = (minute / self.minutes, minute % self.minutes);
        let end = if within == self.minutes - 1 {
            (hour + 1).saturating_mul(self.hour_ms)
        } else {
            hour.saturating_mul(self.hour_ms) + (within + 1) * self.minute_ms
        };
        self.genesis_ms.saturating_add(end)
    }
}

/// What a minute's piece of work is made from, fixed by the block that opened the minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    /// The newest seed the opening block carried.
    pub seed: Hash,
    /// The last beacon to have landed before that block.
    pub beacon: Hash,
}

impl Opened {
    /// The leaf's bytes.
    pub fn encode(&self) -> Vec<u8> {
        [self.seed, self.beacon].concat()
    }

    /// An opened minute from its leaf.
    pub fn decode(bytes: &[u8]) -> Option<Opened> {
        let mut r = Reader::new(bytes);
        let opened = Opened {
            seed: r.arr()?,
            beacon: r.arr()?,
        };
        r.done().then_some(opened)
    }
}

/// One account's claims of one hour.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claims {
    /// The minutes claimed: bit `i` is the hour's minute `i`.
    pub marks: u64,
    /// The commitment of each claimed minute, in the order of the minutes.
    pub commitments: Vec<Hash>,
    /// Whether the answer to the account's lot was accepted.
    pub passed: bool,
}

impl Claims {
    /// The commitment of a claimed minute.
    pub fn commitment(&self, in_hour: u8) -> Option<&Hash> {
        if in_hour >= 64 || self.marks >> in_hour & 1 == 0 {
            return None;
        }
        let before = (self.marks & ((1u64 << in_hour) - 1)).count_ones() as usize;
        self.commitments.get(before)
    }

    /// The leaf's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.marks);
        w.bool(self.passed);
        for c in &self.commitments {
            w.fixed(c);
        }
        w.0
    }

    /// An account's claims from their leaf: one commitment for each minute marked.
    pub fn decode(bytes: &[u8]) -> Option<Claims> {
        let mut r = Reader::new(bytes);
        let (marks, passed) = (r.u64()?, r.bool()?);
        let mut commitments = Vec::new();
        for _ in 0..marks.count_ones() {
            commitments.push(r.arr()?);
        }
        (marks != 0 && r.done()).then_some(Claims {
            marks,
            commitments,
            passed,
        })
    }
}

/// An hour's claims closed: what the hour's beacon is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closed {
    /// The root of the hour's claims, in account order.
    pub root: Hash,
    /// The newest seed the block that closed them carried.
    pub seed: Hash,
}

/// An hour's beacon, landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landed {
    /// The beacon.
    pub value: Hash,
    /// The time of the block it landed in. Answers have their time from here.
    pub at_ms: u64,
}

/// One hour of mining, from its first open minute until its claims are pruned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hour {
    /// Set when the hour's last minute's list is fixed.
    pub closed: Option<Closed>,
    /// Set when the hour's beacon lands.
    pub beacon: Option<Landed>,
    /// Whether the hour's check has gone to the kernel. Its claims are then being pruned.
    pub done: bool,
    /// For each minute of the hour: the claims taken, and those of them from accounts that
    /// had not passed a check.
    pub counts: Vec<(u32, u32)>,
    /// The accounts with a claim.
    pub accounts: u32,
    buckets: Vec<Arc<BTreeMap<Key, Claims>>>,
}

fn bucket_of(account: &Key) -> usize {
    (account[0] as usize) << 4 | (account[1] >> 4) as usize
}

impl Hour {
    fn new(minutes: u64) -> Hour {
        Hour {
            closed: None,
            beacon: None,
            done: false,
            counts: vec![(0, 0); minutes as usize],
            accounts: 0,
            buckets: Vec::new(),
        }
    }

    /// An account's claims.
    pub fn claims_of(&self, account: &Key) -> Option<&Claims> {
        self.buckets.get(bucket_of(account))?.get(account)
    }

    /// The map an account's claims are in, to write to. An hour nobody has claimed in holds
    /// no maps.
    fn bucket_mut(&mut self, account: &Key) -> &mut BTreeMap<Key, Claims> {
        if self.buckets.is_empty() {
            // Every place begins as the one empty map: a map is copied when it is written to.
            self.buckets = std::iter::repeat_n(Arc::new(BTreeMap::new()), BUCKETS).collect();
        }
        Arc::make_mut(&mut self.buckets[bucket_of(account)])
    }

    /// Every account's claims, in account order.
    pub fn claims(&self) -> impl Iterator<Item = (&Key, &Claims)> {
        self.buckets.iter().flat_map(|b| b.iter())
    }

    /// The accounts that claimed a minute, in account order.
    fn list(&self, in_hour: u8) -> Vec<AccountId> {
        self.claims()
            .filter(|(_, c)| c.marks >> in_hour & 1 == 1)
            .map(|(a, _)| AccountId(*a))
            .collect()
    }

    /// The accounts whose answer was accepted, in account order.
    fn passed(&self) -> Vec<AccountId> {
        self.claims()
            .filter(|(_, c)| c.passed)
            .map(|(a, _)| AccountId(*a))
            .collect()
    }

    /// The root of the hour's claims.
    fn root(&self) -> Hash {
        let leaves: Vec<Hash> = self
            .claims()
            .map(|(a, c)| minute::claims_leaf(a, c.marks, &c.commitments))
            .collect();
        minute::claims_root(&leaves)
    }

    /// The hour's leaf: everything of it but the claims, which have a leaf an account.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match &self.closed {
            None => w.u8(0),
            Some(c) => {
                w.u8(1);
                w.fixed(&c.root);
                w.fixed(&c.seed);
            }
        }
        match &self.beacon {
            None => w.u8(0),
            Some(b) => {
                w.u8(1);
                w.fixed(&b.value);
                w.u64(b.at_ms);
            }
        }
        w.bool(self.done);
        w.u32(self.accounts);
        w.count(self.counts.len());
        for (all, new) in &self.counts {
            w.u32(*all);
            w.u32(*new);
        }
        w.0
    }

    /// An hour from its leaf, with no claims.
    pub fn decode(bytes: &[u8]) -> Option<Hour> {
        let mut r = Reader::new(bytes);
        let hour = Hour::read(&mut r)?;
        r.done().then_some(hour)
    }

    fn read(r: &mut Reader<'_>) -> Option<Hour> {
        let closed = match r.u8()? {
            0 => None,
            1 => Some(Closed {
                root: r.arr()?,
                seed: r.arr()?,
            }),
            _ => return None,
        };
        let beacon = match r.u8()? {
            0 => None,
            1 => Some(Landed {
                value: r.arr()?,
                at_ms: r.u64()?,
            }),
            _ => return None,
        };
        let (done, accounts) = (r.bool()?, r.u32()?);
        let mut counts = Vec::new();
        for _ in 0..r.count_of(8)? {
            counts.push((r.u32()?, r.u32()?));
        }
        Some(Hour {
            closed,
            beacon,
            done,
            counts,
            accounts,
            buckets: Vec::new(),
        })
    }
}

/// The key of the leaf of mining's own few values.
pub const GLOBALS_KEY: &[u8] = b"Mg";

/// The key of an opened minute's leaf: what its piece's input is made from.
pub fn opened_key(minute: u64) -> Vec<u8> {
    [b"Mo".as_slice(), &minute.to_be_bytes()].concat()
}

/// The key of an hour's leaf.
pub fn hour_key(hour: u64) -> Vec<u8> {
    [b"Mh".as_slice(), &hour.to_be_bytes()].concat()
}

/// The key of the leaf of one account's claims of one hour.
pub fn claims_key(hour: u64, account: &Key) -> Vec<u8> {
    [b"Mc".as_slice(), &hour.to_be_bytes(), account].concat()
}

/// Who claims which minute.
#[derive(Clone, Copy, Debug)]
pub struct Claimed<'a> {
    /// The account.
    pub account: &'a Key,
    /// The minute, counted from genesis.
    pub minute: u64,
    /// Whether the account has yet to pass a check: a part of each minute's room is kept
    /// for such accounts.
    pub newcomer: bool,
}

/// A beacon that is due: the hour and the seed its delay runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Due {
    /// The hour.
    pub hour: u64,
    /// The seed.
    pub seed: Hash,
}

/// Mining's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mining {
    /// The first minute whose list is not fixed.
    pub next_minute: u64,
    /// The last beacon to have landed; before the first, the chain's genesis beacon.
    pub beacon: Hash,
    /// The minutes that opened, of hours not yet made final.
    pub opened: BTreeMap<u64, Opened>,
    /// The hours in which a minute opened, until their claims are pruned.
    pub hours: BTreeMap<u64, Arc<Hour>>,
    dirty: BTreeSet<Vec<u8>>,
}

impl Mining {
    /// Mining before the chain's first block, at the genesis's time.
    pub fn genesis(chain: &Hash, clock: &Clock, time_ms: u64) -> Mining {
        Mining {
            next_minute: clock.minute_at(time_ms),
            beacon: beacon::genesis(chain),
            opened: BTreeMap::new(),
            hours: BTreeMap::new(),
            dirty: BTreeSet::new(),
        }
    }

    /// The keys of the leaves that changed since this was last called.
    pub fn take_dirty(&mut self) -> BTreeSet<Vec<u8>> {
        std::mem::take(&mut self.dirty)
    }

    fn hour_mut(&mut self, hour: u64) -> Option<&mut Hour> {
        self.dirty.insert(hour_key(hour));
        self.hours.get_mut(&hour).map(Arc::make_mut)
    }

    /// The start of a block at `time_ms` whose newest seed is `seed`, in the kernel's hour
    /// `epoch`: the block's minute opens if it is new; the lists of the minutes this block
    /// closes are fixed and handed to the kernel; the oldest hour is made final if its time
    /// has come; and some of a finished hour's claims are pruned. The items go to the kernel
    /// before the block's transactions.
    pub fn begin(
        &mut self,
        clock: &Clock,
        rules: &NodeRules,
        time_ms: u64,
        seed: &Hash,
        items: &mut Vec<Item>,
    ) {
        // A minute opens with the first block whose time falls in it.
        let now = clock.minute_at(time_ms);
        if now >= self.next_minute && !self.opened.contains_key(&now) {
            self.opened.insert(
                now,
                Opened {
                    seed: *seed,
                    beacon: self.beacon,
                },
            );
            self.dirty.insert(opened_key(now));
            let hour = clock.hour_of(now);
            if let Entry::Vacant(place) = self.hours.entry(hour) {
                place.insert(Arc::new(Hour::new(clock.minutes)));
                self.dirty.insert(hour_key(hour));
            }
        }
        // A minute's list is fixed by the first block at least the grace after its end.
        let mut fixed = 0;
        while fixed < MINUTES_A_BLOCK
            && clock
                .end_of(self.next_minute)
                .saturating_add(rules.claim_grace_ms)
                <= time_ms
        {
            let minute = self.next_minute;
            let (hour, in_hour) = (clock.hour_of(minute), clock.in_hour(minute));
            self.next_minute += 1;
            self.dirty.insert(GLOBALS_KEY.to_vec());
            let Some(h) = self.hours.get(&hour) else {
                continue;
            };
            let accounts = h.list(in_hour);
            if !accounts.is_empty() {
                items.push(Item::Minute(MinuteShares {
                    epoch: hour,
                    minute: in_hour,
                    accounts,
                }));
                fixed += 1;
            }
            // The hour's last minute: its claims are closed, and its beacon can be made.
            if in_hour as u64 == clock.minutes - 1 {
                let root = h.root();
                if let Some(h) = self.hour_mut(hour) {
                    h.closed = Some(Closed { root, seed: *seed });
                }
            }
        }
        // The oldest hour is made final when the kernel's time for its check has come, its
        // beacon has landed, and the answers have had their time.
        let oldest = self.hours.iter().find(|(_, h)| !h.done);
        if let Some((&hour, h)) = oldest {
            let ready = h.closed.is_some()
                && h.beacon.is_some_and(|b| {
                    time_ms >= b.at_ms.saturating_add(rules.proving_ms)
                        && clock.hour_at(time_ms) >= hour.saturating_add(clock.credit_after)
                });
            if ready {
                items.push(Item::Check(HourCheck {
                    epoch: hour,
                    passed: h.passed(),
                }));
                if let Some(h) = self.hour_mut(hour) {
                    h.done = true;
                }
                let first = hour * clock.minutes;
                for minute in first..first + clock.minutes {
                    if self.opened.remove(&minute).is_some() {
                        self.dirty.insert(opened_key(minute));
                    }
                }
            }
        }
        self.prune();
    }

    /// Removes some of the claims of the oldest hour, if it is finished, and the hour when
    /// none is left.
    fn prune(&mut self) {
        let Some((&hour, h)) = self.hours.iter().next().filter(|(_, h)| h.done) else {
            return;
        };
        let gone: Vec<Key> = h.claims().take(PRUNED_A_BLOCK).map(|(a, _)| *a).collect();
        if gone.len() as u32 >= h.accounts {
            self.hours.remove(&hour);
            self.dirty.insert(hour_key(hour));
        } else if let Some(h) = self.hour_mut(hour) {
            for account in &gone {
                h.bucket_mut(account).remove(account);
            }
            h.accounts -= gone.len() as u32;
        }
        for account in &gone {
            self.dirty.insert(claims_key(hour, account));
        }
    }

    /// Whether a claim would be taken by a block at `time_ms`.
    pub fn claimable(
        &self,
        clock: &Clock,
        rules: &NodeRules,
        claim: &Claimed<'_>,
        time_ms: u64,
    ) -> Result<(), &'static str> {
        let minute = claim.minute;
        if !self.opened.contains_key(&minute) {
            return Err("mining/minute-not-open");
        }
        let closes = clock.end_of(minute).saturating_add(rules.claim_grace_ms);
        if minute < self.next_minute || time_ms >= closes {
            return Err("mining/minute-closed");
        }
        let in_hour = clock.in_hour(minute);
        let Some(h) = self.hours.get(&clock.hour_of(minute)) else {
            return Err("mining/minute-not-open");
        };
        if h.claims_of(claim.account)
            .is_some_and(|c| c.marks >> in_hour & 1 == 1)
        {
            return Err("mining/already-claimed");
        }
        let (all, new) = h.counts.get(in_hour as usize).copied().unwrap_or_default();
        if all >= rules.claims_per_minute {
            return Err("mining/minute-full");
        }
        if claim.newcomer && new >= rules.newcomer_claims_per_minute {
            return Err("mining/newcomers-full");
        }
        Ok(())
    }

    /// Takes an account's claim for a minute with its commitment, in a block at `time_ms`,
    /// or refuses it and changes nothing.
    pub fn claim(
        &mut self,
        clock: &Clock,
        rules: &NodeRules,
        claim: &Claimed<'_>,
        commitment: &Hash,
        time_ms: u64,
    ) -> Result<(), &'static str> {
        self.claimable(clock, rules, claim, time_ms)?;
        let (hour, in_hour) = (clock.hour_of(claim.minute), clock.in_hour(claim.minute));
        let h = self.hour_mut(hour).ok_or("mining/minute-not-open")?;
        let claims = h
            .bucket_mut(claim.account)
            .entry(*claim.account)
            .or_default();
        let first = claims.marks == 0;
        let before = (claims.marks & ((1u64 << in_hour) - 1)).count_ones() as usize;
        claims.commitments.insert(before, *commitment);
        claims.marks |= 1 << in_hour;
        h.accounts += u32::from(first);
        let count = &mut h.counts[in_hour as usize];
        count.0 += 1;
        count.1 += u32::from(claim.newcomer);
        self.dirty.insert(claims_key(hour, claim.account));
        Ok(())
    }

    /// The beacon that is due: of the oldest hour whose claims have closed and whose beacon
    /// has not landed. Beacons land in order, each made from the one before.
    pub fn due(&self, chain: &Hash) -> Option<Due> {
        let (&hour, h) = self.hours.iter().find(|(_, h)| h.beacon.is_none())?;
        let closed = h.closed?;
        Some(Due {
            hour,
            seed: BeaconInput {
                chain: *chain,
                hour,
                previous: self.beacon,
                claims_root: closed.root,
                closing_seed: closed.seed,
            }
            .seed(),
        })
    }

    /// The beacon that a result and its proof give for `hour`, if that hour's beacon is the
    /// one due and the delay's proof holds.
    pub fn beacon_of(
        &self,
        chain: &Hash,
        rules: &NodeRules,
        hour: u64,
        output: &Elem,
        proof: &Elem,
    ) -> Result<Hash, &'static str> {
        let due = self
            .due(chain)
            .filter(|d| d.hour == hour)
            .ok_or("mining/no-beacon-due")?;
        beacon::check(&due.seed, rules.beacon_squarings, output, proof)
            .map_err(|_| "mining/bad-beacon")
    }

    /// Lands the beacon of `hour` in a block at `time_ms`, if [`Mining::beacon_of`] gives
    /// one. Returns the beacon.
    pub fn land(
        &mut self,
        chain: &Hash,
        rules: &NodeRules,
        hour: u64,
        output: &Elem,
        proof: &Elem,
        time_ms: u64,
    ) -> Result<Hash, &'static str> {
        let value = self.beacon_of(chain, rules, hour, output, proof)?;
        if let Some(h) = self.hour_mut(hour) {
            h.beacon = Some(Landed {
                value,
                at_ms: time_ms,
            });
        }
        self.beacon = value;
        self.dirty.insert(GLOBALS_KEY.to_vec());
        Ok(value)
    }

    /// The minutes an account must prove for an hour, once the hour's beacon has landed.
    pub fn lot_of(&self, rules: &NodeRules, hour: u64, account: &Key) -> Option<Vec<u8>> {
        let h = self.hours.get(&hour)?;
        let claims = h.claims_of(account)?;
        Some(minute::lot(
            &h.beacon?.value,
            account,
            hour,
            claims.marks,
            rules.checks as u8,
        ))
    }

    /// Everything of an answer but the proofs: the hour is being proven, the account claimed
    /// and has not been answered for, the minutes are its lot in order, and each result is
    /// the one its claim committed to. A result that passes this was made by doing the piece.
    pub fn answerable(
        &self,
        rules: &NodeRules,
        hour: u64,
        account: &Key,
        proven: &[Proven],
    ) -> Result<(), &'static str> {
        let h = self
            .hours
            .get(&hour)
            .filter(|h| !h.done && h.beacon.is_some())
            .ok_or("mining/hour-not-proving")?;
        let claims = h.claims_of(account).ok_or("mining/no-claim")?;
        if claims.passed {
            return Err("mining/already-answered");
        }
        let lot = self.lot_of(rules, hour, account).unwrap_or_default();
        if !proven.iter().map(|p| p.minute).eq(lot.iter().copied()) {
            return Err("mining/not-the-lot");
        }
        let committed = proven
            .iter()
            .all(|p| claims.commitment(p.minute) == Some(&minute::commitment(&p.output)));
        if !committed {
            return Err("mining/not-the-committed-result");
        }
        Ok(())
    }

    /// The whole of an answer: [`Mining::answerable`], and each result's proof against the
    /// piece's input rebuilt from the state.
    pub fn verify_answer(
        &self,
        chain: &Hash,
        clock: &Clock,
        rules: &NodeRules,
        hour: u64,
        account: &Key,
        proven: &[Proven],
    ) -> Result<(), &'static str> {
        self.answerable(rules, hour, account, proven)?;
        for p in proven {
            let minute = hour * clock.minutes + p.minute as u64;
            let opened = self.opened.get(&minute).ok_or("mining/minute-not-open")?;
            let input = piece::input(chain, &opened.seed, &opened.beacon, minute, account);
            piece::verify(&input, rules.piece_squarings, &p.output, &p.proof)
                .map_err(|_| "mining/bad-proof")?;
        }
        Ok(())
    }

    /// Takes the answer to an account's lot, or refuses it and changes nothing.
    pub fn answer(
        &mut self,
        chain: &Hash,
        clock: &Clock,
        rules: &NodeRules,
        hour: u64,
        account: &Key,
        proven: &[Proven],
    ) -> Result<(), &'static str> {
        self.verify_answer(chain, clock, rules, hour, account, proven)?;
        let h = self.hour_mut(hour).ok_or("mining/hour-not-proving")?;
        if let Some(claims) = h.bucket_mut(account).get_mut(account) {
            claims.passed = true;
        }
        self.dirty.insert(claims_key(hour, account));
        Ok(())
    }

    /// Everything of a first check but the proof (decision 138): the account has never passed
    /// a check (`newcomer`, the kernel's word); the minute's list is fixed and its hour not
    /// final; the minute is the first the account claimed in any hour not final; at most
    /// [`FIRST_CHECK_MINUTES`] of its claimed minutes have had their lists fixed; and the
    /// result is the one its claim committed to.
    pub fn first_answerable(
        &self,
        clock: &Clock,
        account: &Key,
        minute: u64,
        output: &Elem,
        newcomer: bool,
    ) -> Result<(), &'static str> {
        if !newcomer {
            return Err("mining/already-checked");
        }
        if minute >= self.next_minute {
            return Err("mining/minute-not-fixed");
        }
        let (hour, in_hour) = (clock.hour_of(minute), clock.in_hour(minute));
        let h = self
            .hours
            .get(&hour)
            .filter(|h| !h.done)
            .ok_or("mining/hour-final")?;
        let claims = h.claims_of(account).ok_or("mining/no-claim")?;
        let committed = claims.commitment(in_hour).ok_or("mining/no-claim")?;
        // The first claimed minute: none before it in this hour or an earlier one still open.
        let earlier_hour = self
            .hours
            .range(..hour)
            .any(|(_, h)| !h.done && h.claims_of(account).is_some());
        if earlier_hour || claims.marks & ((1u64 << in_hour) - 1) != 0 {
            return Err("mining/not-the-first-minute");
        }
        // The minutes credited so far: claimed, with their lists fixed.
        let credited: u32 = self
            .hours
            .range(hour..)
            .filter_map(|(&hr, h)| Some((hr, h.claims_of(account)?.marks)))
            .map(|(hr, marks)| {
                let fixed = self.next_minute.saturating_sub(hr * clock.minutes);
                let mask = if fixed >= 64 {
                    u64::MAX
                } else {
                    (1u64 << fixed) - 1
                };
                (marks & mask).count_ones()
            })
            .sum();
        if credited > u32::from(FIRST_CHECK_MINUTES) {
            return Err("mining/first-check-too-late");
        }
        if *committed != minute::commitment(output) {
            return Err("mining/not-the-committed-result");
        }
        Ok(())
    }

    /// The whole of a first check: [`Mining::first_answerable`], and the proof of the piece
    /// against its input rebuilt from the state. A pass shows every squaring of the minute's
    /// piece was done: there is no lot, since the whole minute is proven.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_first(
        &self,
        chain: &Hash,
        clock: &Clock,
        rules: &NodeRules,
        account: &Key,
        minute: u64,
        output: &Elem,
        proof: &Elem,
        newcomer: bool,
    ) -> Result<(), &'static str> {
        self.first_answerable(clock, account, minute, output, newcomer)?;
        let opened = self.opened.get(&minute).ok_or("mining/minute-not-open")?;
        let input = piece::input(chain, &opened.seed, &opened.beacon, minute, account);
        piece::verify(&input, rules.piece_squarings, output, proof).map_err(|_| "mining/bad-proof")
    }

    fn globals(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.next_minute);
        w.fixed(&self.beacon);
        w.0
    }

    /// Every leaf of mining's state.
    pub fn leaves(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = vec![(GLOBALS_KEY.to_vec(), self.globals())];
        out.extend(
            self.opened
                .iter()
                .map(|(m, o)| (opened_key(*m), o.encode())),
        );
        for (hour, h) in &self.hours {
            out.push((hour_key(*hour), h.encode()));
            out.extend(h.claims().map(|(a, c)| (claims_key(*hour, a), c.encode())));
        }
        out
    }

    /// The bytes of one leaf, or none if mining holds nothing under the key.
    pub fn leaf(&self, key: &[u8]) -> Option<Vec<u8>> {
        let number = |rest: &[u8]| Some(u64::from_be_bytes(rest.get(..8)?.try_into().ok()?));
        match key {
            [b'M', b'g'] => Some(self.globals()),
            [b'M', b'o', rest @ ..] if rest.len() == 8 => {
                self.opened.get(&number(rest)?).map(Opened::encode)
            }
            [b'M', b'h', rest @ ..] if rest.len() == 8 => {
                self.hours.get(&number(rest)?).map(|h| h.encode())
            }
            [b'M', b'c', rest @ ..] if rest.len() == 40 => {
                let account: Key = rest[8..].try_into().ok()?;
                self.hours
                    .get(&number(rest)?)?
                    .claims_of(&account)
                    .map(Claims::encode)
            }
            _ => None,
        }
    }

    /// The whole of mining's state, for a snapshot.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(&self.globals());
        w.count(self.opened.len());
        for (minute, opened) in &self.opened {
            w.u64(*minute);
            w.fixed(&opened.encode());
        }
        w.count(self.hours.len());
        for (hour, h) in &self.hours {
            w.u64(*hour);
            w.bytes(&h.encode());
            w.count(h.accounts as usize);
            for (account, claims) in h.claims() {
                w.fixed(account);
                w.bytes(&claims.encode());
            }
        }
        w.0
    }

    /// Mining's state from [`Mining::encode`]'s bytes.
    pub fn decode(bytes: &[u8]) -> Option<Mining> {
        let mut r = Reader::new(bytes);
        let mut g = Reader::new(r.bytes()?);
        let (next_minute, beacon) = (g.u64()?, g.arr()?);
        let mut opened = BTreeMap::new();
        for _ in 0..r.count_of(72)? {
            let minute = r.u64()?;
            opened.insert(minute, Opened::decode(r.fixed(64)?)?);
        }
        let mut hours = BTreeMap::new();
        for _ in 0..r.count_of(12)? {
            let hour = r.u64()?;
            let mut h = Hour::decode(r.bytes()?)?;
            let mut last: Option<Key> = None;
            let accounts = r.count_of(36 + 9 + 32)?;
            for _ in 0..accounts {
                let account: Key = r.arr()?;
                // In account order and once each: the bytes of a state are one form only.
                if last.is_some_and(|l| l >= account) {
                    return None;
                }
                last = Some(account);
                let claims = Claims::decode(r.bytes()?)?;
                h.bucket_mut(&account).insert(account, claims);
            }
            if accounts as u32 != h.accounts {
                return None;
            }
            hours.insert(hour, Arc::new(h));
        }
        (g.done() && r.done()).then_some(Mining {
            next_minute,
            beacon,
            opened,
            hours,
            dirty: BTreeSet::new(),
        })
    }
}

/// Blocks a beacon may stay due before every validator computes it, and not only the one its
/// hour falls to: ten seconds of blocks at 200 ms.
const BEACON_WAIT_BLOCKS: u64 = 50;

/// Whether the validator `me` should begin the delay of the beacon that is due on `state`,
/// which is the last finalized state. `seen` is the validator's own note of the hour that is
/// due: the height it was first seen due at, and whether the delay was begun.
///
/// The hour falls to one validator of the set, `hour mod n` in the set's order, which begins
/// at once. The others begin if the beacon is still due [`BEACON_WAIT_BLOCKS`] later. Nobody
/// is paid for it: there is one right answer, and whoever's lands first is the beacon.
pub fn beacon_job(state: &Chain, me: &Key, seen: &mut Option<(u64, u64, bool)>) -> Option<Due> {
    let Some(due) = state.mining.due(&state.config.chain_id) else {
        *seen = None;
        return None;
    };
    let height = state.head.height;
    let (first, begun) = match *seen {
        Some((hour, first, begun)) if hour == due.hour => (first, begun),
        _ => (height, false),
    };
    let set = &state.registry.term_at(height).set;
    let mine = set.get((due.hour % set.len().max(1) as u64) as usize) == Some(me);
    let begin = !begun && (mine || height >= first + BEACON_WAIT_BLOCKS);
    *seen = Some((due.hour, first, begun || begin));
    begin.then_some(due)
}

/// Runs the delay of a beacon that is due and returns the call that lands it. This is the
/// long part: `squarings` squarings, one after another.
pub fn compute_beacon(due: &Due, squarings: u64) -> Call {
    let made = beacon::compute(&due.seed, squarings, DEFAULT_PROOF_MEMORY);
    Call::Beacon {
        hour: due.hour,
        output: Box::new(made.y),
        proof: Box::new(made.proof),
    }
}
