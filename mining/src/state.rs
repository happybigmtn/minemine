//! The mining state machine.
//!
//! The kernel owns one [`Mining`] and calls it from its own transition function:
//!
//! - [`Mining::begin_block`] once at the start of every block, with the block's time and
//!   the chain's seed that block carries;
//! - [`Mining::claim`], [`Mining::check`] and [`Mining::post_beacon`] for the three kinds
//!   of mining transaction, in the block's order.
//!
//! Each returns a typed refusal that changes nothing, or the [`Effect`]s the kernel must
//! act on. [`Effect::Credited`] is the only one that moves money.
//!
//! # An hour's life
//!
//! Hours and minutes are counted from genesis by the times of blocks. "The close of hour
//! `k`" is the first block whose time is in a later hour.
//!
//! | When | What happens to hour `h` |
//! |---|---|
//! | A block's time first falls in a minute of `h` | That minute opens: its seed and the last landed beacon are recorded as its input. A minute in which no block falls never opens and cannot be mined |
//! | From then to the close of `h + 1` | Pieces may be done, and claims for `h` are taken. A later claim by the same account replaces its earlier one |
//! | The close of `h + 1` | Claims for `h` close. Their root is fixed and the beacon's seed with it |
//! | Some minutes later | The beacon lands ([`Mining::post_beacon`]). Each claim's lot is now known |
//! | From then to the crediting close | Checks are taken, from anyone |
//! | The first close at least `proving_minutes` after the beacon landed: normally the close of `h + 2` | The hour is credited. Each minute's pool is divided equally among the accounts that marked it and whose check was accepted. Claims without an accepted check earn nothing |
//!
//! So a share is credited between two and three hours after its minute, where GDD 9.1
//! says "at the close of the following hour". The lot must be drawn after claims close
//! and proofs must follow the lot, so crediting cannot come before claims close; and the
//! GDD also settles that work may be done until the end of the following hour. This
//! module keeps the catch-up and credits one hour later. See the lane report.

use std::collections::{BTreeMap, BTreeSet};

use draupnir_entropy::beacon::{self, BeaconInput};
use draupnir_entropy::hash::Hash;
use draupnir_entropy::merkle;
use draupnir_entropy::vdf::Elem;

use crate::claim::{lot, Check, Claim, MARKS_MASK};
use crate::lane::{self, LaneRefusal, LaneUse, Room, TurnBase};
use crate::params::{Params, MINUTES, MINUTE_MS};
use crate::piece;
use crate::schedule;
use crate::Account;

/// What the kernel must do, or may want to know, after a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Claims for an hour have closed.
    ClaimsClosed {
        /// The hour mined.
        hour: u64,
        /// How many accounts claimed.
        claims: u32,
        /// The root of their claims, in account order.
        root: Hash,
    },
    /// A beacon can now be computed: this is its seed. Standby machines act on this.
    BeaconDue {
        /// The hour whose claims it is made from.
        hour: u64,
        /// The 32 bytes to put through the delay.
        seed: Hash,
        /// The delay's length.
        squarings: u64,
    },
    /// A beacon has landed. The kernel runs the bank's hourly trade on it.
    BeaconLanded {
        /// The hour whose claims it was made from.
        hour: u64,
        /// The beacon.
        value: Hash,
    },
    /// An hour is settled. The kernel credits each account its amount, and the treasury
    /// the same total, in this block.
    Credited {
        /// The hour mined.
        hour: u64,
        /// What each account earned, in account order. No account appears twice and none
        /// with nothing.
        credits: Vec<(Account, u128)>,
        /// The sum of `credits`: the MINE mined by work in this hour.
        mined: u128,
        /// The treasury's equal credit (GDD 9.1, invariant 15). Always equal to `mined`.
        treasury: u128,
        /// How many claims earned nothing because no check of theirs was accepted.
        voided: u32,
    },
}

/// Why a call was refused. A refusal changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MiningError {
    /// The block's time is before genesis.
    BeforeGenesis,
    /// The block's time is earlier than the last block's.
    TimeWentBack,
    /// No block has begun yet.
    NotStarted,
    /// The claim is for an hour that has not begun.
    HourNotBegun,
    /// Claims for that hour have closed.
    ClaimsClosed,
    /// The claim marks a bit that is not a minute of the hour.
    BadMarks,
    /// The claim marks no minute.
    EmptyClaim,
    /// The claim marks a minute that has not opened, or that no block fell in.
    MinuteNotOpened,
    /// The mining lane did not take the claim.
    Lane(LaneRefusal),
    /// The hour is not being checked: its beacon has not landed, or it has been credited.
    NotProving,
    /// The account made no claim for that hour.
    NoClaim,
    /// The account's check for that hour has already been accepted.
    AlreadyProven,
    /// The check does not give exactly the minutes the lot picked, in the lot's order.
    WrongPieces,
    /// An opening's path does not lead from its output to the claim's root.
    BadPath,
    /// An opening's proof does not show its output to be the piece for that account and
    /// minute.
    BadProof,
    /// No beacon is waiting to be posted.
    NoBeaconDue,
    /// The beacon posted is not for the hour that is due.
    WrongBeaconHour,
    /// The beacon's proof does not match its seed.
    BadBeacon,
}

impl core::fmt::Display for MiningError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            MiningError::BeforeGenesis => "the block's time is before genesis",
            MiningError::TimeWentBack => "the block's time is earlier than the last block's",
            MiningError::NotStarted => "no block has begun",
            MiningError::HourNotBegun => "that hour has not begun",
            MiningError::ClaimsClosed => "claims for that hour have closed",
            MiningError::BadMarks => "a mark is not a minute of the hour",
            MiningError::EmptyClaim => "the claim marks no minute",
            MiningError::MinuteNotOpened => "a marked minute has not opened",
            MiningError::Lane(LaneRefusal::Full) => "the mining lane is full this hour",
            MiningError::Lane(LaneRefusal::NoTurn) => {
                "the account has no turn to claim for that hour"
            }
            MiningError::NotProving => "that hour is not being checked",
            MiningError::NoClaim => "the account made no claim for that hour",
            MiningError::AlreadyProven => "the account's check was already accepted",
            MiningError::WrongPieces => "the check is not of the pieces the lot picked",
            MiningError::BadPath => "an opening's path does not lead to the claim's root",
            MiningError::BadProof => "an opening's proof does not match",
            MiningError::NoBeaconDue => "no beacon is due",
            MiningError::WrongBeaconHour => "the beacon is not for the hour that is due",
            MiningError::BadBeacon => "the beacon's proof does not match",
        };
        f.write_str(s)
    }
}

impl std::error::Error for MiningError {}

/// Where an hour is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Claims are being taken.
    Open,
    /// Claims have closed and the beacon has not landed.
    AwaitingBeacon,
    /// The beacon has landed and checks are being taken.
    Proving,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Open,
    Closed {
        root: Hash,
        closing_seed: Hash,
    },
    Proving {
        beacon: Hash,
        credit_after_hour: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    claim: Claim,
    proven: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hour {
    turn_base: TurnBase,
    claims: BTreeMap<Account, Entry>,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MinuteRecord {
    seed: Hash,
    beacon: Hash,
}

/// Everything mining keeps between blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mining {
    params: Params,
    /// The last block's time and minute.
    clock: Option<(u64, u64)>,
    /// The minutes that opened and whose hour is not yet credited.
    minutes: BTreeMap<u64, MinuteRecord>,
    /// The hours in which a minute opened and that are not yet credited.
    hours: BTreeMap<u64, Hour>,
    /// The last beacon to land.
    beacon: Hash,
    /// How many accounts claimed in the last hour whose claims closed.
    last_miners: u32,
    lane_use: LaneUse,
    /// Every account that has had a claim accepted.
    claimed_before: BTreeSet<Account>,
    /// All MINE mined by work so far.
    mined: u128,
}

impl Mining {
    /// Mining at genesis: nothing mined, and the genesis beacon standing.
    pub fn new(params: Params) -> Self {
        let beacon = beacon::genesis(&params.chain);
        Mining {
            params,
            clock: None,
            minutes: BTreeMap::new(),
            hours: BTreeMap::new(),
            beacon,
            last_miners: 0,
            lane_use: LaneUse::default(),
            claimed_before: BTreeSet::new(),
            mined: 0,
        }
    }

    /// The parameters of genesis.
    pub fn params(&self) -> &Params {
        &self.params
    }

    /// The last beacon to land.
    pub fn beacon(&self) -> &Hash {
        &self.beacon
    }

    /// All MINE mined by work so far. The treasury has been credited the same.
    pub fn mined(&self) -> u128 {
        self.mined
    }

    /// The current minute, counted from genesis, once a block has begun.
    pub fn minute(&self) -> Option<u64> {
        self.clock.map(|(_, m)| m)
    }

    /// Whether an account has ever had a claim accepted.
    pub fn has_claimed(&self, account: &Account) -> bool {
        self.claimed_before.contains(account)
    }

    /// Where an hour is in its life. `None` if no minute of it opened, or it is credited.
    pub fn phase(&self, hour: u64) -> Option<Phase> {
        self.hours.get(&hour).map(|h| match h.stage {
            Stage::Open => Phase::Open,
            Stage::Closed { .. } => Phase::AwaitingBeacon,
            Stage::Proving { .. } => Phase::Proving,
        })
    }

    /// The input of `account`'s piece for `minute`. `None` if the minute has not opened
    /// or its hour is credited.
    pub fn piece_input(&self, minute: u64, account: &Account) -> Option<Hash> {
        let rec = self.minutes.get(&minute)?;
        Some(piece::input(
            &self.params.chain,
            &rec.seed,
            &rec.beacon,
            minute,
            account,
        ))
    }

    /// The claim an account has standing for an hour.
    pub fn claim_of(&self, hour: u64, account: &Account) -> Option<&Claim> {
        self.hours.get(&hour)?.claims.get(account).map(|e| &e.claim)
    }

    /// The minutes an account must prove for an hour, once its beacon has landed.
    pub fn lot_of(&self, hour: u64, account: &Account) -> Option<Vec<u8>> {
        let h = self.hours.get(&hour)?;
        let Stage::Proving { beacon, .. } = h.stage else {
            return None;
        };
        let entry = h.claims.get(account)?;
        Some(lot(&beacon, account, &entry.claim, self.params.checks))
    }

    /// Whether an account holds a turn to claim for an hour that has begun.
    pub fn has_turn(&self, hour: u64, account: &Account) -> Option<bool> {
        let h = self.hours.get(&hour)?;
        Some(lane::has_turn(
            &self.params.lane,
            &h.turn_base,
            hour,
            account,
        ))
    }

    /// The beacon that can be computed now: the hour it is for and its seed. Beacons land
    /// in the order their hours' claims closed, each built on the one before.
    pub fn beacon_due(&self) -> Option<(u64, Hash)> {
        self.hours.iter().find_map(|(&hour, h)| match h.stage {
            Stage::Closed { root, closing_seed } => Some((
                hour,
                BeaconInput {
                    chain: self.params.chain,
                    hour,
                    previous: self.beacon,
                    claims_root: root,
                    closing_seed,
                }
                .seed(),
            )),
            _ => None,
        })
    }

    fn due_effect(&self) -> Option<Effect> {
        self.beacon_due().map(|(hour, seed)| Effect::BeaconDue {
            hour,
            seed,
            squarings: self.params.beacon_squarings,
        })
    }

    /// Begins a block: `time_ms` is the block's time and `seed` the chain's seed it
    /// carries. Opens the minute if the block is the first in it, and on the first block
    /// of an hour closes claims and credits what is due.
    pub fn begin_block(&mut self, time_ms: u64, seed: &Hash) -> Result<Vec<Effect>, MiningError> {
        let minute = self
            .params
            .minute_of(time_ms)
            .ok_or(MiningError::BeforeGenesis)?;
        if let Some((last, _)) = self.clock {
            if time_ms < last {
                return Err(MiningError::TimeWentBack);
            }
        }
        let hour = minute / MINUTES;
        let mut effects = Vec::new();
        let first_of_hour = self.clock.is_none_or(|(_, m)| m / MINUTES < hour);
        if first_of_hour {
            self.lane_use = LaneUse::default();
            let due_before = self.beacon_due().is_some();
            // Claims close for every hour that ended at least an hour ago.
            let closing: Vec<u64> = self
                .hours
                .iter()
                .filter(|(&h, state)| h + 2 <= hour && state.stage == Stage::Open)
                .map(|(&h, _)| h)
                .collect();
            for h in closing {
                let state = self.hours.get_mut(&h).expect("listed above");
                let leaves: Vec<Hash> = state
                    .claims
                    .iter()
                    .map(|(a, e)| e.claim.digest(a))
                    .collect();
                let root = merkle::root(&leaves);
                state.stage = Stage::Closed {
                    root,
                    closing_seed: *seed,
                };
                self.last_miners = leaves.len() as u32;
                effects.push(Effect::ClaimsClosed {
                    hour: h,
                    claims: leaves.len() as u32,
                    root,
                });
            }
            if !due_before {
                effects.extend(self.due_effect());
            }
            // Hours whose time for checks has run out are credited.
            let crediting: Vec<u64> = self
                .hours
                .iter()
                .filter(|(_, state)| matches!(state.stage, Stage::Proving { credit_after_hour, .. } if credit_after_hour < hour))
                .map(|(&h, _)| h)
                .collect();
            for h in crediting {
                effects.push(self.credit(h));
            }
        }
        if self.clock.is_none_or(|(_, m)| m < minute) {
            self.minutes.insert(
                minute,
                MinuteRecord {
                    seed: *seed,
                    beacon: self.beacon,
                },
            );
            let base = TurnBase {
                beacon: self.beacon,
                miners: self.last_miners,
            };
            self.hours.entry(hour).or_insert(Hour {
                turn_base: base,
                claims: BTreeMap::new(),
                stage: Stage::Open,
            });
        }
        self.clock = Some((time_ms, minute));
        Ok(effects)
    }

    /// Divides an hour's pools and forgets the hour.
    fn credit(&mut self, hour: u64) -> Effect {
        let state = self
            .hours
            .remove(&hour)
            .expect("an hour being credited exists");
        let pool = schedule::minute_pool(&self.params, hour);
        let mut miners = [0u64; MINUTES as usize];
        for entry in state.claims.values().filter(|e| e.proven) {
            for m in entry.claim.minutes() {
                miners[m as usize] += 1;
            }
        }
        let mut credits = Vec::new();
        let mut mined = 0u128;
        let mut voided = 0u32;
        for (account, entry) in &state.claims {
            if !entry.proven {
                voided += 1;
                continue;
            }
            let amount: u128 = entry
                .claim
                .minutes()
                .iter()
                .map(|&m| schedule::share(pool, miners[m as usize]))
                .sum();
            if amount > 0 {
                credits.push((*account, amount));
                mined += amount;
            }
        }
        let first = Params::first_minute(hour);
        for m in first..first + MINUTES {
            self.minutes.remove(&m);
        }
        debug_assert!(mined <= schedule::hour_pool(&self.params, hour));
        self.mined += mined;
        debug_assert!(self.mined <= schedule::cap(&self.params));
        Effect::Credited {
            hour,
            credits,
            mined,
            treasury: mined,
            voided,
        }
    }

    /// Takes an account's claim for an hour, replacing any earlier one. Returns the room
    /// of the lane it was let into.
    pub fn claim(&mut self, account: &Account, claim: &Claim) -> Result<Room, MiningError> {
        let (_, minute) = self.clock.ok_or(MiningError::NotStarted)?;
        let now = minute / MINUTES;
        if claim.hour > now {
            return Err(MiningError::HourNotBegun);
        }
        if claim.hour + 1 < now {
            return Err(MiningError::ClaimsClosed);
        }
        if claim.marks & !MARKS_MASK != 0 {
            return Err(MiningError::BadMarks);
        }
        if claim.marks == 0 {
            return Err(MiningError::EmptyClaim);
        }
        let first = Params::first_minute(claim.hour);
        if claim
            .minutes()
            .iter()
            .any(|&m| !self.minutes.contains_key(&(first + m as u64)))
        {
            return Err(MiningError::MinuteNotOpened);
        }
        // A marked minute opened, so the hour exists; and by its time it is still open.
        let state = self
            .hours
            .get_mut(&claim.hour)
            .ok_or(MiningError::MinuteNotOpened)?;
        debug_assert_eq!(state.stage, Stage::Open);
        let newcomer = !self.claimed_before.contains(account);
        let room = lane::admit(
            &self.params.lane,
            &mut self.lane_use,
            &state.turn_base,
            claim.hour,
            account,
            newcomer,
        )
        .map_err(MiningError::Lane)?;
        state.claims.insert(
            *account,
            Entry {
                claim: *claim,
                proven: false,
            },
        );
        self.claimed_before.insert(*account);
        Ok(room)
    }

    /// Takes the beacon for the hour that is due: the delay's output and its proof.
    pub fn post_beacon(
        &mut self,
        hour: u64,
        output: &Elem,
        proof: &Elem,
    ) -> Result<Vec<Effect>, MiningError> {
        let (time_ms, _) = self.clock.ok_or(MiningError::NotStarted)?;
        let (due, seed) = self.beacon_due().ok_or(MiningError::NoBeaconDue)?;
        if hour != due {
            return Err(MiningError::WrongBeaconHour);
        }
        let value = beacon::check(&seed, self.params.beacon_squarings, output, proof)
            .map_err(|_| MiningError::BadBeacon)?;
        // The hour is credited at the first close that is at least `proving_minutes`
        // after this block: the close of the hour that the last millisecond before that
        // moment falls in.
        let wait = self.params.proving_minutes.saturating_mul(MINUTE_MS);
        let credit_at = time_ms.saturating_add(wait.saturating_sub(1));
        let credit_after_hour = self
            .params
            .minute_of(credit_at)
            .expect("a time after a block's is after genesis")
            / MINUTES;
        self.hours
            .get_mut(&hour)
            .expect("the due hour exists")
            .stage = Stage::Proving {
            beacon: value,
            credit_after_hour,
        };
        self.beacon = value;
        let mut effects = vec![Effect::BeaconLanded { hour, value }];
        effects.extend(self.due_effect());
        Ok(effects)
    }

    /// Takes the check of an account's claim. Anyone may send it. A refused check changes
    /// nothing, so a false one sent by a stranger cannot void an honest claim.
    pub fn check(&mut self, account: &Account, check: &Check) -> Result<(), MiningError> {
        let state = self.hours.get(&check.hour).ok_or(MiningError::NotProving)?;
        let Stage::Proving { beacon, .. } = state.stage else {
            return Err(MiningError::NotProving);
        };
        let entry = state.claims.get(account).ok_or(MiningError::NoClaim)?;
        if entry.proven {
            return Err(MiningError::AlreadyProven);
        }
        let picked = lot(&beacon, account, &entry.claim, self.params.checks);
        if check.openings.len() != picked.len()
            || check
                .openings
                .iter()
                .zip(&picked)
                .any(|(o, &m)| o.minute != m)
        {
            return Err(MiningError::WrongPieces);
        }
        let first = Params::first_minute(check.hour);
        for o in &check.openings {
            let leaf = piece::done_leaf(o.minute, &o.output);
            if !merkle::verify(
                &entry.claim.outputs_root,
                MINUTES,
                o.minute as u64,
                &leaf,
                &o.path,
            ) {
                return Err(MiningError::BadPath);
            }
        }
        for o in &check.openings {
            let minute = first + o.minute as u64;
            let input = self
                .piece_input(minute, account)
                .expect("a marked minute opened");
            piece::verify(&input, self.params.piece_squarings, &o.output, &o.proof)
                .map_err(|_| MiningError::BadProof)?;
        }
        self.hours
            .get_mut(&check.hour)
            .and_then(|h| h.claims.get_mut(account))
            .expect("found above")
            .proven = true;
        Ok(())
    }
}
