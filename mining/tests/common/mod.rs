//! A small world for the tests: a chain's clock, honest devices, and a standby machine.
#![allow(dead_code)]

use draupnir_mining::claim::{Check, Claim};
use draupnir_mining::entropy::beacon;
use draupnir_mining::entropy::hash::{tagged, Hash};
use draupnir_mining::lane::LaneParams;
use draupnir_mining::miner::HourWork;
use draupnir_mining::params::{Params, HOUR_MS, MINE, MINUTE_MS};
use draupnir_mining::piece;
use draupnir_mining::state::{Effect, Mining, MiningError};
use draupnir_mining::Account;

pub const GENESIS: u64 = 1_700_000_000_000;
/// Squarings in a test's piece and beacon: few enough to do thousands of times, and more
/// than 127, below which every proof is the identity and proves nothing to a test.
pub const PIECE: u64 = 136;
pub const BEACON: u64 = 150;

/// Parameters with the settled schedule and small work.
pub fn params() -> Params {
    Params {
        chain: [0xD7; 32],
        genesis_ms: GENESIS,
        piece_squarings: PIECE,
        beacon_squarings: BEACON,
        checks: 3,
        first_hour_pool: 15_000 * MINE,
        halving_hours: 15_000,
        proving_minutes: 30,
        lane: LaneParams {
            general: 1_000,
            newcomers: 50,
        },
    }
}

pub fn account(i: u32) -> Account {
    tagged("test/account", &[&i.to_be_bytes()])
}

pub fn entropy(i: u64) -> Hash {
    tagged("test/entropy", &[&i.to_be_bytes()])
}

/// An hour's crediting: the credits, the MINE mined, the treasury's credit, the claims voided.
pub type Settled = (Vec<(Account, u128)>, u128, u128, u32);

pub struct World {
    pub m: Mining,
    pub blocks: u64,
    pub effects: Vec<Effect>,
}

impl World {
    pub fn new(p: Params) -> Self {
        World {
            m: Mining::new(p),
            blocks: 0,
            effects: Vec::new(),
        }
    }

    /// A block at `ms` milliseconds after genesis, carrying a seed of its own.
    pub fn block(&mut self, ms: u64) -> Vec<Effect> {
        self.try_block(ms).expect("the block is in order")
    }

    pub fn try_block(&mut self, ms: u64) -> Result<Vec<Effect>, MiningError> {
        self.blocks += 1;
        let seed = tagged("test/chain-seed", &[&self.blocks.to_be_bytes()]);
        let e = self.m.begin_block(GENESIS + ms, &seed)?;
        self.effects.extend(e.iter().cloned());
        Ok(e)
    }

    /// One block at the start of every minute from the one after the current up to
    /// `minute`, so that every minute on the way opens.
    pub fn run_to(&mut self, minute: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        let from = self.m.minute().map_or(0, |m| m + 1);
        for m in from..=minute {
            out.extend(self.block(m * MINUTE_MS));
        }
        out
    }

    /// The outputs an honest device has after doing `minutes` (places in the hour) of
    /// `hour` for `who`. The minutes must have opened.
    pub fn work(&self, who: &Account, hour: u64, minutes: &[u8]) -> HourWork {
        let mut w = HourWork::new(hour);
        for &m in minutes {
            let input = self
                .m
                .piece_input(hour * 60 + m as u64, who)
                .expect("the minute opened");
            w.record(m, piece::work(&input, self.m.params().piece_squarings));
        }
        w
    }

    /// Does the minutes, and claims them.
    pub fn mine(&mut self, who: &Account, hour: u64, minutes: &[u8]) -> HourWork {
        let w = self.work(who, hour, minutes);
        let claim = w.claim(entropy(hour)).expect("something was done");
        self.m.claim(who, &claim).expect("the claim is in order");
        w
    }

    /// The standby machine: computes the beacon that is due and posts it.
    pub fn land_beacon(&mut self) -> Hash {
        let (hour, seed) = self.m.beacon_due().expect("a beacon is due");
        let p = beacon::compute(&seed, self.m.params().beacon_squarings, 1 << 16);
        let e = self
            .m
            .post_beacon(hour, &p.y, &p.proof)
            .expect("the beacon is right");
        self.effects.extend(e);
        *self.m.beacon()
    }

    /// The check an honest device sends for what it did, proving each picked piece again.
    pub fn answer(&self, who: &Account, w: &HourWork) -> Option<Check> {
        self.answer_with(who, w, self.m.params().piece_squarings)
    }

    pub fn answer_with(&self, who: &Account, w: &HourWork, t: u64) -> Option<Check> {
        let lot = self.m.lot_of(w.hour(), who)?;
        w.answer(&lot, |m| {
            let input = self
                .m
                .piece_input(w.hour() * 60 + m as u64, who)
                .expect("the minute opened");
            piece::work_with_proof(&input, t, 1 << 16)
        })
    }

    pub fn prove(&mut self, who: &Account, w: &HourWork) -> Result<(), MiningError> {
        let check = self.answer(who, w).ok_or(MiningError::WrongPieces)?;
        self.m.check(who, &check)
    }

    /// The credits of `hour`, once it has been credited.
    pub fn credited(&self, hour: u64) -> Option<Settled> {
        self.effects.iter().find_map(|e| match e {
            Effect::Credited {
                hour: h,
                credits,
                mined,
                treasury,
                voided,
            } if *h == hour => Some((credits.clone(), *mined, *treasury, *voided)),
            _ => None,
        })
    }

    pub fn credit_of(&self, hour: u64, who: &Account) -> u128 {
        let (credits, ..) = self.credited(hour).expect("the hour was credited");
        credits
            .iter()
            .find(|(a, _)| a == who)
            .map_or(0, |(_, v)| *v)
    }
}

pub fn claim_of(w: &HourWork, i: u64) -> Claim {
    w.claim(entropy(i)).expect("something was done")
}

pub const HOUR: u64 = HOUR_MS;
pub const MINUTE: u64 = MINUTE_MS;
