//! Who holds a place (GDD 10.3 and 10.4; Validators, section 6.1).
//!
//! A deterministic state machine. It holds the stage, every operator on the bench or in a place,
//! the motions the seated set is voting on, the measurements it makes of the bench, the set
//! changes waiting for a key ceremony, and the terms and their handoffs. One method,
//! [`Registry::apply`], takes every input; [`Registry::plan`] says whether a key ceremony is due
//! and among whom.
//!
//! Three rules shape it:
//!
//! - **Nothing changes the seated set but a completed ceremony.** A vote, the lot and a removal
//!   only queue a change ([`Pending`]); the set that signs is the set that holds shares.
//! - **A ceremony runs only for a cause** (GDD 10.4, "No routine reshare, at any stage"): a stage
//!   boundary, a slashing, the 26-week rekey at Open, or a change of set.
//! - **Removal is by rule, never by vote** (Validators 6.1): a slashing, or a share revealed by
//!   at least `f + 1` different dealers in each of two ceremonies.

use crate::{
    handoff::{self, Handoff, HandoffError, OperatorId},
    wire::{Reader, Writer},
};
use commonware_cryptography::{Hasher, Sha256};
use commonware_utils::{Faults, N3f1};
use std::collections::{BTreeMap, BTreeSet};

/// The longest gateway address an operator may register, in bytes.
pub const GATEWAY_MAX: usize = 64;

/// The number of project operators the chain starts with: the seven places of the Home stage
/// (GDD 10.3, the stage table).
pub const GENESIS_PLACES: usize = 7;

/// The domain of a lot ticket (GDD 10.3, "The lot").
pub const LOT_DOMAIN: &[u8] = b"draupnir/lot";

/// Consecutive void or failed ceremonies below [`Stage::Minority`] after which a silent operator
/// is automatically dropped from the next ceremony's set so a single silent validator at
/// [`Stage::SharedKey`] (or earlier) cannot permanently veto rekeys.
pub const MAX_CONSECUTIVE_VOID_CEREMONIES: u32 = 2;

/// A figure in basis points may not exceed this.
const BPS: u16 = 10_000;

/// The faults a set of `n` tolerates: `(n - 1) / 3`, the library's `N3f1`; 0 for an empty set.
fn faults(n: usize) -> u32 {
    if n == 0 {
        0
    } else {
        N3f1::max_faults(n)
    }
}

/// The quorum of a set of `n`: `n - f`; 0 for an empty set.
fn quorum_of(n: usize) -> u32 {
    n as u32 - faults(n)
}

/// A stage of the set's opening (GDD 10.3, the stage table).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Seven places, all the project's, on the project's own machines.
    Home,
    /// Seven places, all the project's, spread over hosting providers and countries.
    Spread,
    /// Ten places, six the project's: the project can no longer sign alone.
    SharedKey,
    /// Thirteen places, four the project's: the project can no longer halt alone.
    Minority,
    /// Thirty-one places, two the project's: 21 held by tenure and 10 drawn by lot.
    Open,
}

/// What a stage fixes about the set (GDD 10.3, the stage table; Validators 6.1, "Caps").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageRule {
    /// The places of the stage.
    pub places: u8,
    /// The most places the project may hold.
    pub project: u8,
    /// The places held by tenure. They are the places numbered below this figure.
    pub tenured: u8,
    /// The places drawn by lot. They are the places numbered from `tenured` up.
    pub drawn: u8,
    /// The fewest hosting providers the set must be on to enter the stage.
    pub min_hosts: u8,
    /// The fewest countries the set must be in to enter the stage.
    pub min_countries: u8,
    /// The most places on one hosting provider.
    pub host_cap: u8,
    /// The most places in one country.
    pub country_cap: u8,
}

impl Stage {
    /// The stage's rule.
    ///
    /// The design states: Spread, at most two places on one provider, four or more providers, two
    /// or more countries; Minority, no provider with more than three places; Open, six on one
    /// hosting network and ten in one country. Where it states no cap, the cap here is the
    /// stage's number of places, except Shared key's host cap of three, which is Minority's
    /// figure taken one stage early so that no stage's cap is tighter than the one before it.
    pub const fn rule(self) -> StageRule {
        match self {
            Stage::Home => StageRule {
                places: 7,
                project: 7,
                tenured: 7,
                drawn: 0,
                min_hosts: 1,
                min_countries: 1,
                host_cap: 7,
                country_cap: 7,
            },
            Stage::Spread => StageRule {
                places: 7,
                project: 7,
                tenured: 7,
                drawn: 0,
                min_hosts: 4,
                min_countries: 2,
                host_cap: 2,
                country_cap: 7,
            },
            Stage::SharedKey => StageRule {
                places: 10,
                project: 6,
                tenured: 10,
                drawn: 0,
                min_hosts: 1,
                min_countries: 1,
                host_cap: 3,
                country_cap: 10,
            },
            Stage::Minority => StageRule {
                places: 13,
                project: 4,
                tenured: 13,
                drawn: 0,
                min_hosts: 1,
                min_countries: 1,
                host_cap: 3,
                country_cap: 13,
            },
            Stage::Open => StageRule {
                places: 31,
                project: 2,
                tenured: 21,
                drawn: 10,
                min_hosts: 1,
                min_countries: 1,
                host_cap: 6,
                country_cap: 10,
            },
        }
    }

    /// The stage after this one, if any.
    pub const fn next(self) -> Option<Stage> {
        match self {
            Stage::Home => Some(Stage::Spread),
            Stage::Spread => Some(Stage::SharedKey),
            Stage::SharedKey => Some(Stage::Minority),
            Stage::Minority => Some(Stage::Open),
            Stage::Open => None,
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Stage::Home => 0,
            Stage::Spread => 1,
            Stage::SharedKey => 2,
            Stage::Minority => 3,
            Stage::Open => 4,
        }
    }

    const fn from_tag(tag: u8) -> Option<Stage> {
        Some(match tag {
            0 => Stage::Home,
            1 => Stage::Spread,
            2 => Stage::SharedKey,
            3 => Stage::Minority,
            4 => Stage::Open,
            _ => return None,
        })
    }
}

/// The figures the design tags as hypotheses (GDD 10.3: "The figures in the triggers are
/// hypotheses"), kept as fields so that a test network can run with others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// Days on the bench before an operator may be drawn by lot, and the length of the
    /// availability record kept for each operator (GDD 10.3: "runs a standby node for 90 days").
    pub bench_days: u64,
    /// The availability an operator's record must average, in basis points (GDD 10.3: "at 99%").
    pub bench_availability_bps: u16,
    /// Bench days before admission by vote into the Shared key stage (GDD 10.3, the stage table).
    pub admit_days_shared_key: u64,
    /// Bench days before admission by vote into the Minority stage.
    pub admit_days_minority: u64,
    /// Bench days before admission by vote into the Open stage.
    pub admit_days_open: u64,
    /// Clean rehearsal ceremonies needed before the Shared key stage (GDD 10.3, the stage table).
    pub rehearsals: u32,
    /// Operators that must wait on the bench beyond those seated at Open (GDD 10.3: "ten more on
    /// the bench").
    pub open_bench_reserve: u32,
    /// Drawn places that end their term, and are drawn, each week (GDD 10.3, "The lot").
    pub lot_places_per_week: u8,
    /// The term of a drawn place, in weeks (GDD 10.3, "The lot").
    pub lot_term_weeks: u64,
    /// The most drawn places on one hosting network. The design says "a stated number"; two is
    /// this crate's figure, not the design's.
    pub drawn_host_cap: u8,
    /// The most drawn places in one cluster of operators that the validators' round-trip times
    /// place together. Two is this crate's figure, not the design's.
    pub drawn_cluster_cap: u8,
    /// Two operators are placed together when every reporter saw their round-trip times within
    /// this many milliseconds of each other. Two is this crate's figure, not the design's.
    pub cluster_ms: u32,
    /// Weeks between scheduled rekeys at the Open stage (GDD 10.4, "A rekey makes a new key").
    pub rekey_weeks_open: u64,
    /// Days a motion stays open before it lapses. Seven is this crate's figure.
    pub motion_days: u64,
    /// The ceremonies in which an operator's share must be revealed by `f + 1` dealers before it
    /// is removed (Validators 6.1: "in each of two ceremonies").
    pub reveal_ceremonies: u32,
}

impl Rules {
    /// The settled figures.
    pub const fn settled() -> Rules {
        Rules {
            bench_days: 90,
            bench_availability_bps: 9_900,
            admit_days_shared_key: 30,
            admit_days_minority: 60,
            admit_days_open: 90,
            rehearsals: 2,
            open_bench_reserve: 10,
            lot_places_per_week: 2,
            lot_term_weeks: 5,
            drawn_host_cap: 2,
            drawn_cluster_cap: 2,
            cluster_ms: 2,
            rekey_weeks_open: 26,
            motion_days: 7,
            reveal_ceremonies: 2,
        }
    }

    /// The bench days admission by vote asks at `stage`, or `None` at Home and Spread, where
    /// every place is the project's and nobody is admitted.
    pub const fn admission_days(&self, stage: Stage) -> Option<u64> {
        match stage {
            Stage::Home | Stage::Spread => None,
            Stage::SharedKey => Some(self.admit_days_shared_key),
            Stage::Minority => Some(self.admit_days_minority),
            Stage::Open => Some(self.admit_days_open),
        }
    }

    fn write(&self, w: &mut Writer) {
        w.u64(self.bench_days);
        w.u16(self.bench_availability_bps);
        w.u64(self.admit_days_shared_key);
        w.u64(self.admit_days_minority);
        w.u64(self.admit_days_open);
        w.u32(self.rehearsals);
        w.u32(self.open_bench_reserve);
        w.u8(self.lot_places_per_week);
        w.u64(self.lot_term_weeks);
        w.u8(self.drawn_host_cap);
        w.u8(self.drawn_cluster_cap);
        w.u32(self.cluster_ms);
        w.u64(self.rekey_weeks_open);
        w.u64(self.motion_days);
        w.u32(self.reveal_ceremonies);
    }

    fn read(r: &mut Reader<'_>) -> Option<Rules> {
        Some(Rules {
            bench_days: r.u64()?,
            bench_availability_bps: r.u16()?,
            admit_days_shared_key: r.u64()?,
            admit_days_minority: r.u64()?,
            admit_days_open: r.u64()?,
            rehearsals: r.u32()?,
            open_bench_reserve: r.u32()?,
            lot_places_per_week: r.u8()?,
            lot_term_weeks: r.u64()?,
            drawn_host_cap: r.u8()?,
            drawn_cluster_cap: r.u8()?,
            cluster_ms: r.u32()?,
            rekey_weeks_open: r.u64()?,
            motion_days: r.u64()?,
            reveal_ceremonies: r.u32()?,
        })
    }
}

/// What an operator declares when it registers (GDD 10.3: "registers its keys, host and
/// country").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorInfo {
    /// The account the operator's place is paid to.
    pub account: [u8; 32],
    /// The number of the hosting network it runs on.
    pub host: u32,
    /// The country it declares, as two letters.
    pub country: [u8; 2],
    /// The address of its gateway, at most [`GATEWAY_MAX`] bytes.
    pub gateway: String,
}

/// Why an operator was removed (Validators 6.1: "Removal is by rule, never by vote").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Removal {
    /// Its identity key signed two different dealer logs for one ceremony round.
    Slashed,
    /// Its share was revealed by at least `f + 1` different dealers in each of two ceremonies.
    Revealed,
    /// It was silent across [`MAX_CONSECUTIVE_VOID_CEREMONIES`] consecutive void ceremonies below
    /// [`Stage::Minority`], blocking rekey progress.
    Silent,
}

/// Where an operator stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// On the bench: registered, measured, in no place.
    Bench,
    /// In a place.
    Seated {
        /// The place's number.
        place: u8,
        /// For a drawn place, the week in which its term ends; `None` for a tenured place.
        drawn_until_week: Option<u64>,
    },
    /// Removed by rule. A removed operator that held a place keeps it in [`Registry::places`]
    /// until the next ceremony, because it holds a share until then.
    Removed(Removal),
}

/// One operator's record (Validators, section 7: "for every seat and every standby").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operator {
    /// The account its place is paid to.
    pub account: [u8; 32],
    /// The number of the hosting network it runs on.
    pub host: u32,
    /// The country it declares.
    pub country: [u8; 2],
    /// The address of its gateway.
    pub gateway: String,
    /// Whether it is one of the project's own operators. Only the genesis operators are.
    pub project: bool,
    /// Where it stands.
    pub status: Status,
    /// The day it registered.
    pub joined_day: u64,
    /// Its daily availability in basis points, oldest first, the last `bench_days` days at most.
    pub availability: Vec<u16>,
    /// The nonce its next signed input must carry.
    pub nonce: u64,
    /// The ceremonies in which its share was revealed by at least `f + 1` different dealers.
    pub reveal_ceremonies: u32,
    /// The leader turns that fell to its place.
    pub leader_turns: u64,
    /// Of those, the turns it missed. They cut pay and never remove a place (Validators 6.1).
    pub leader_missed: u64,
    /// The watchers' latest figure for its gateway, in basis points (GDD 10.3, "Gateways are a
    /// duty of a place"). 10,000 until a figure is given.
    pub gateway_bps: u16,
}

impl Operator {
    fn new(info: OperatorInfo, project: bool, status: Status, day: u64) -> Operator {
        Operator {
            account: info.account,
            host: info.host,
            country: info.country,
            gateway: info.gateway,
            project,
            status,
            joined_day: day,
            availability: Vec::new(),
            nonce: 0,
            reveal_ceremonies: 0,
            leader_turns: 0,
            leader_missed: 0,
            gateway_bps: BPS,
        }
    }

    fn removed(&self) -> bool {
        matches!(self.status, Status::Removed(_))
    }

    fn write(&self, w: &mut Writer) {
        w.fixed(&self.account);
        w.u32(self.host);
        w.fixed(&self.country);
        w.bytes(self.gateway.as_bytes());
        w.bool(self.project);
        match self.status {
            Status::Bench => w.u8(0),
            Status::Seated {
                place,
                drawn_until_week,
            } => {
                w.u8(1);
                w.u8(place);
                write_option_u64(w, drawn_until_week);
            }
            Status::Removed(Removal::Slashed) => w.u8(2),
            Status::Removed(Removal::Revealed) => w.u8(3),
            Status::Removed(Removal::Silent) => w.u8(4),
        }
        w.u64(self.joined_day);
        w.count(self.availability.len());
        for figure in &self.availability {
            w.u16(*figure);
        }
        w.u64(self.nonce);
        w.u32(self.reveal_ceremonies);
        w.u64(self.leader_turns);
        w.u64(self.leader_missed);
        w.u16(self.gateway_bps);
    }

    fn read(r: &mut Reader<'_>) -> Option<Operator> {
        let account = r.arr()?;
        let host = r.u32()?;
        let country = r.arr()?;
        let gateway = String::from_utf8(r.bytes()?).ok()?;
        let project = r.bool()?;
        let status = match r.u8()? {
            0 => Status::Bench,
            1 => Status::Seated {
                place: r.u8()?,
                drawn_until_week: read_option_u64(r)?,
            },
            2 => Status::Removed(Removal::Slashed),
            3 => Status::Removed(Removal::Revealed),
            4 => Status::Removed(Removal::Silent),
            _ => return None,
        };
        let joined_day = r.u64()?;
        let n = r.count(2)?;
        let mut availability = Vec::with_capacity(n);
        for _ in 0..n {
            availability.push(r.u16()?);
        }
        Some(Operator {
            account,
            host,
            country,
            gateway,
            project,
            status,
            joined_day,
            availability,
            nonce: r.u64()?,
            reveal_ceremonies: r.u32()?,
            leader_turns: r.u64()?,
            leader_missed: r.u64()?,
            gateway_bps: r.u16()?,
        })
    }
}

fn write_option_u64(w: &mut Writer, v: Option<u64>) {
    match v {
        None => w.u8(0),
        Some(v) => {
            w.u8(1);
            w.u64(v);
        }
    }
}

fn read_option_u64(r: &mut Reader<'_>) -> Option<Option<u64>> {
    match r.u8()? {
        0 => Some(None),
        1 => Some(Some(r.u64()?)),
        _ => None,
    }
}

/// One term: the span between two key ceremonies (GDD 10.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    /// The term's number; the first is 0.
    pub number: u64,
    /// The first block height the term's key signs: the takeover height plus one, or 0.
    pub start_height: u64,
    /// The term's encoded group public key.
    pub key: Vec<u8>,
    /// The term's set, ascending.
    pub set: Vec<OperatorId>,
    /// The handoff from the term before, once the node has gathered its signatures.
    pub handoff: Option<Handoff>,
}

/// The set changes waiting for a ceremony.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    /// The stage the set has voted to advance to.
    pub stage: Option<Stage>,
    /// Operators that take a place at the next ceremony that applies them, by place.
    pub join: BTreeMap<u8, OperatorId>,
    /// Operators that leave their place: the removed, drawn operators whose term has ended, and
    /// the project operators that give up a place at a stage advance.
    pub leave: BTreeSet<OperatorId>,
    /// A slashing asks for a new key, not a reshare.
    pub rekey_forced: bool,
}

/// What the seated set votes on (GDD 10.3, "Tenure, the lot, and the slow route").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Motion {
    /// Admit a bench operator into a vacant tenured place.
    Admit {
        /// The operator.
        operator: OperatorId,
        /// The place.
        place: u8,
    },
    /// Give a drawn operator a vacant tenured place (GDD 10.3: "Promotion to tenure is never
    /// automatic").
    Tenure {
        /// The operator.
        operator: OperatorId,
        /// The place.
        place: u8,
    },
    /// Advance to the next stage.
    Advance {
        /// The stage to advance to.
        to: Stage,
    },
}

impl Motion {
    fn write(&self, w: &mut Writer) {
        match self {
            Motion::Admit { operator, place } => {
                w.u8(0);
                w.fixed(operator);
                w.u8(*place);
            }
            Motion::Tenure { operator, place } => {
                w.u8(1);
                w.fixed(operator);
                w.u8(*place);
            }
            Motion::Advance { to } => {
                w.u8(2);
                w.u8(to.tag());
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Option<Motion> {
        Some(match r.u8()? {
            0 => Motion::Admit {
                operator: r.arr()?,
                place: r.u8()?,
            },
            1 => Motion::Tenure {
                operator: r.arr()?,
                place: r.u8()?,
            },
            2 => Motion::Advance {
                to: Stage::from_tag(r.u8()?)?,
            },
            _ => return None,
        })
    }

    /// The motion's canonical bytes, as a transaction carries it.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        self.write(&mut w);
        w.0
    }

    /// A motion from its canonical bytes; none for any other bytes.
    pub fn decode(bytes: &[u8]) -> Option<Motion> {
        let mut r = Reader(bytes);
        let motion = Motion::read(&mut r)?;
        r.done().then_some(motion)
    }

    fn names(&self, id: &OperatorId) -> bool {
        match self {
            Motion::Admit { operator, .. } | Motion::Tenure { operator, .. } => operator == id,
            Motion::Advance { .. } => false,
        }
    }
}

/// An open motion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MotionState {
    /// The day of its first vote.
    pub opened_day: u64,
    /// The operators that have voted for it.
    pub votes: BTreeSet<OperatorId>,
}

/// When an input is applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ctx {
    /// The height of the block the input is in.
    pub height: u64,
    /// The chain's day, counted from the first block.
    pub day: u64,
}

/// The kind of a key ceremony (GDD 10.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A fresh key among the new set.
    Rekey,
    /// The same key, shared anew among the new set.
    Reshare,
    /// A practice ceremony that changes neither key nor set (GDD 10.3: "two clean rehearsal
    /// ceremonies").
    Rehearsal,
}

/// A ceremony's result, raised by the node when the ceremony's logs are final.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The ceremony's round; it must be [`Registry::ceremony_round`].
    pub round: u64,
    /// The kind of ceremony.
    pub kind: Kind,
    /// Whether the ceremony produced a key.
    pub ok: bool,
    /// The set the key was shared among, ascending.
    pub new_set: Vec<OperatorId>,
    /// The encoded group public key it produced.
    pub new_key: Vec<u8>,
    /// The last block height of the old term.
    pub takeover_height: u64,
    /// For each player whose share was published, the number of different dealers that revealed
    /// it.
    pub reveals: Vec<(OperatorId, u32)>,
}

/// An input to the registry. The node verifies every signature; the registry is given the signer
/// and checks its nonce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// An operator joins the bench. Open to anyone (GDD 10.3, "The bench is open to anyone").
    Register {
        /// The operator.
        signer: OperatorId,
        /// Its nonce: 0.
        nonce: u64,
        /// What it declares.
        info: OperatorInfo,
    },
    /// An operator changes its host, country or gateway.
    Update {
        /// The operator.
        signer: OperatorId,
        /// Its nonce.
        nonce: u64,
        /// The new hosting network.
        host: u32,
        /// The new country.
        country: [u8; 2],
        /// The new gateway address.
        gateway: String,
    },
    /// A seated operator's measurement of another operator for the current day.
    Probe {
        /// The seated operator reporting.
        signer: OperatorId,
        /// Its nonce.
        nonce: u64,
        /// The operator measured, on the bench or seated.
        target: OperatorId,
        /// The share of the day the target answered, in basis points.
        up_bps: u16,
        /// The round-trip time to the target, in milliseconds.
        rtt_ms: u32,
    },
    /// A seated operator's vote for a motion.
    Vote {
        /// The seated operator voting.
        signer: OperatorId,
        /// Its nonce.
        nonce: u64,
        /// The motion.
        motion: Motion,
    },
    /// The day boundary, raised by the node. `ctx.day` is the day that begins.
    CloseDay {
        /// The chain's seed for the lot, on a week boundary (Validators 6.1, "The draw").
        beacon: Option<[u8; 32]>,
    },
    /// Evidence the node has verified: the operator's identity key signed two different dealer
    /// logs for one ceremony round.
    Slash {
        /// The operator.
        operator: OperatorId,
    },
    /// A leader turn fell to a place.
    LeaderTurn {
        /// The place.
        place: u8,
        /// Whether its holder took the turn.
        taken: bool,
    },
    /// The watchers' figure for a place's gateway.
    Gateway {
        /// The place.
        place: u8,
        /// Availability and delay as one figure, in basis points.
        bps: u16,
    },
    /// A key ceremony's result.
    Ceremony(Outcome),
    /// The handoff into the latest term.
    Handoff(Handoff),
}

/// Who a place pays, as the money kernel is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// Nobody holds the place.
    Empty,
    /// The project holds it.
    Project,
    /// An outside operator holds it and is paid at this account.
    Outsider([u8; 32]),
}

/// What an input did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// An operator joined the bench.
    Registered {
        /// The operator.
        operator: OperatorId,
    },
    /// An operator changed what it declares.
    Updated {
        /// The operator.
        operator: OperatorId,
    },
    /// A vote was counted and the motion is still open.
    Voted {
        /// The motion.
        motion: Motion,
        /// The seated operators that have voted for it.
        votes: u32,
    },
    /// A motion reached the quorum and its change is queued.
    MotionPassed {
        /// The motion.
        motion: Motion,
    },
    /// A motion lapsed.
    MotionExpired {
        /// The motion.
        motion: Motion,
    },
    /// A day's measurements were folded into the records.
    DayClosed {
        /// The day that began.
        day: u64,
    },
    /// The lot was run (GDD 10.3, "The lot").
    LotDrawn {
        /// The week.
        week: u64,
        /// The drawn operators whose term ended.
        left: Vec<OperatorId>,
        /// The operators drawn.
        drawn: Vec<OperatorId>,
        /// The number of tickets in the draw.
        tickets: u32,
    },
    /// A week boundary passed with no seed, so no lot was run.
    LotSkipped {
        /// The week.
        week: u64,
    },
    /// An operator was removed by rule.
    Removed {
        /// The operator.
        operator: OperatorId,
        /// The rule.
        removal: Removal,
    },
    /// A rule asked for an operator's removal, and it was held back because fewer than a quorum
    /// of the seated set would have been left in good standing.
    RemovalHeld {
        /// The operator.
        operator: OperatorId,
        /// The rule.
        removal: Removal,
    },
    /// A rehearsal ended.
    RehearsalDone {
        /// Its round.
        round: u64,
        /// Whether it produced a key with no share published.
        clean: bool,
    },
    /// A ceremony produced no key. The old key and set stand.
    CeremonyFailed {
        /// Its round.
        round: u64,
    },
    /// A ceremony produced a key but published more shares than its stage allows, so it does not
    /// count (GDD 10.4). The old key and set stand.
    CeremonyVoid {
        /// Its round.
        round: u64,
    },
    /// A silent operator was automatically dropped from the next ceremony's set after being
    /// silent across [`MAX_CONSECUTIVE_VOID_CEREMONIES`] consecutive void ceremonies below
    /// [`Stage::Minority`].
    SilentDropped {
        /// The operator dropped from the next ceremony's set.
        operator: OperatorId,
        /// How many consecutive void ceremonies it was silent across.
        void_ceremonies: u32,
    },
    /// The stage advanced.
    StageBegan {
        /// The new stage.
        stage: Stage,
    },
    /// A place's holder changed. The node forwards this to the money kernel.
    PlaceSet {
        /// The place.
        place: u8,
        /// Its holder now.
        holder: Holder,
    },
    /// A new term began.
    TermBegan {
        /// The term's number.
        number: u64,
        /// The first height its key signs.
        start_height: u64,
        /// The ceremony that made it.
        kind: Kind,
    },
    /// The handoff into a term was checked and stored.
    HandoffStored {
        /// The term.
        term: u64,
    },
}

/// What the registry cannot yet see for a stage advance (GDD 10.3, "Ready when, all of").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unready {
    /// Too few independent operators with the stage's days at the stage's availability, or, for
    /// Spread, a place of the seven that is empty.
    Operators,
    /// The set is on too few hosting providers.
    Hosts,
    /// The set is in too few countries.
    Countries,
    /// A provider would hold more places than the stage allows.
    HostCap,
    /// Too few clean rehearsal ceremonies.
    Rehearsals,
    /// Too few operators left on the bench.
    Bench,
}

/// Why an input is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Genesis was not given exactly seven distinct project operators.
    GenesisCount,
    /// The signer's nonce is not the one expected.
    Nonce {
        /// The nonce expected.
        expected: u64,
        /// The nonce given.
        got: u64,
    },
    /// The operator is not registered.
    UnknownOperator,
    /// The operator was removed by rule; it cannot act, be acted on, or register again.
    RemovedOperator,
    /// The operator is already registered.
    AlreadyRegistered,
    /// The gateway address is longer than [`GATEWAY_MAX`] bytes.
    GatewayTooLong,
    /// The signer holds no place.
    NotSeated,
    /// A figure in basis points is above 10,000.
    BadFigure,
    /// An operator reported on itself.
    SelfProbe,
    /// The signer already reported on this target today.
    AlreadyProbed,
    /// The signer already voted for this motion.
    AlreadyVoted,
    /// The operator to admit is not on the bench.
    NotOnBench,
    /// The operator already waits for a place.
    AlreadyQueued,
    /// The stage has no place of that number.
    NoSuchPlace,
    /// The place is drawn by lot, not held by tenure.
    NotTenuredPlace,
    /// The place is held, or already promised.
    PlaceTaken,
    /// Nobody is admitted at this stage: every place is the project's.
    StageClosed,
    /// The operator has too few days on the bench.
    BenchDays,
    /// The operator's availability record is below the mark.
    Availability,
    /// A hosting provider would hold more places than the stage allows.
    HostCap,
    /// A country would hold more places than the stage allows.
    CountryCap,
    /// The project would hold more places than the stage allows.
    ProjectCap,
    /// A hosting provider would hold more drawn places than allowed.
    DrawnHostCap,
    /// The set would be on fewer hosting providers than the stage asks.
    TooFewHosts,
    /// The set would be in fewer countries than the stage asks.
    TooFewCountries,
    /// The operator holds no drawn place.
    NotDrawn,
    /// The stage voted on is not the next one.
    NotNextStage,
    /// A stage advance is already waiting for its ceremony.
    AdvancePending,
    /// The stage is not ready.
    NotReady(Unready),
    /// The day was already closed.
    DayAlreadyClosed,
    /// Nobody holds the place.
    VacantPlace,
    /// The ceremony's round is not the round expected.
    WrongRound,
    /// Removing the operator would leave fewer than a quorum of the seated set in good standing.
    SetFloor,
    /// No ceremony is due.
    NotDue,
    /// The ceremony is not of the kind that is due.
    WrongKind,
    /// The ceremony's set is not the set that was planned.
    WrongSet,
    /// A reshare came back with a different key.
    KeyChanged,
    /// A rekey came back with the same key.
    KeyUnchanged,
    /// The takeover height is behind the chain, or not above the previous takeover height.
    BadTakeover,
    /// The reveals name an operator twice.
    BadReveals,
    /// There is no term waiting for its handoff.
    NoHandoffDue,
    /// The handoff does not name the latest term's number, key, set and takeover height.
    HandoffMismatch,
    /// The handoff's signatures do not hold.
    Handoff(HandoffError),
}

/// Why a ceremony is due (GDD 10.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A stage boundary: "each stage that strengthens a promise needs a new key".
    StageAdvance,
    /// A slashing.
    Slash,
    /// The scheduled rekey at the Open stage.
    Scheduled,
    /// The set changes and nothing asks for a new key.
    SetChange,
}

/// A ceremony that is due.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The round it must report.
    pub round: u64,
    /// Rekey or reshare.
    pub kind: Kind,
    /// The set to share the key among, ascending.
    pub set: Vec<OperatorId>,
    /// Why it is due.
    pub reason: Reason,
}

/// The places as the next ceremony would leave them.
struct Projection {
    places: Vec<Option<OperatorId>>,
    /// Whether that ceremony also begins the pending stage.
    advancing: bool,
}

/// The registry's whole state. Every field is consensus state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// The chain's id, which every handoff's message carries.
    pub chain_id: [u8; 32],
    /// The figures in force.
    pub rules: Rules,
    /// The stage.
    pub stage: Stage,
    /// Every operator ever registered, by identity key.
    pub operators: BTreeMap<OperatorId, Operator>,
    /// The holder of each place; as long as the stage's number of places. This is the set that
    /// holds shares of the current key.
    pub places: Vec<Option<OperatorId>>,
    /// Every term, the first at index 0.
    pub terms: Vec<Term>,
    /// The set changes waiting for a ceremony.
    pub pending: Pending,
    /// The open motions.
    pub motions: BTreeMap<Motion, MotionState>,
    /// Today's reports, by (reporter, target): availability in basis points and round-trip time
    /// in milliseconds.
    pub probes: BTreeMap<(OperatorId, OperatorId), (u16, u32)>,
    /// The latest round-trip time each reporter measured to each target, by (reporter, target).
    pub rtt: BTreeMap<(OperatorId, OperatorId), u32>,
    /// The round the next ceremony must report.
    pub ceremony_round: u64,
    /// Rehearsals that produced a key with no share published.
    pub clean_rehearsals: u32,
    /// The week of the last rekey.
    pub last_rekey_week: u64,
    /// The last day closed.
    pub closed_day: u64,
    /// Consecutive void/failed ceremonies below [`Stage::Minority`] in which each operator was
    /// silent (its share was revealed). Cleared on any successful ceremony.
    pub void_ceremonies: BTreeMap<OperatorId, u32>,
}

impl Registry {
    /// The first block's registry: the Home stage, exactly seven project operators seated in
    /// places 0 to 6 in ascending key order, and term 0 with `genesis_key` from height 0
    /// (GDD 10.3, the stage table).
    pub fn genesis(
        chain_id: [u8; 32],
        rules: Rules,
        project_operators: Vec<(OperatorId, OperatorInfo)>,
        genesis_key: Vec<u8>,
    ) -> Result<Registry, Refusal> {
        let mut operators = BTreeMap::new();
        for (id, info) in project_operators {
            if info.gateway.len() > GATEWAY_MAX {
                return Err(Refusal::GatewayTooLong);
            }
            if operators.insert(id, info).is_some() {
                return Err(Refusal::GenesisCount);
            }
        }
        if operators.len() != GENESIS_PLACES {
            return Err(Refusal::GenesisCount);
        }
        let operators: BTreeMap<OperatorId, Operator> = operators
            .into_iter()
            .enumerate()
            .map(|(place, (id, info))| {
                let status = Status::Seated {
                    place: place as u8,
                    drawn_until_week: None,
                };
                (id, Operator::new(info, true, status, 0))
            })
            .collect();
        let set: Vec<OperatorId> = operators.keys().copied().collect();
        Ok(Registry {
            chain_id,
            rules,
            stage: Stage::Home,
            places: set.iter().copied().map(Some).collect(),
            operators,
            terms: vec![Term {
                number: 0,
                start_height: 0,
                key: genesis_key,
                set,
                handoff: None,
            }],
            pending: Pending::default(),
            motions: BTreeMap::new(),
            probes: BTreeMap::new(),
            rtt: BTreeMap::new(),
            ceremony_round: 0,
            clean_rehearsals: 0,
            last_rekey_week: 0,
            closed_day: 0,
            void_ceremonies: BTreeMap::new(),
        })
    }

    /// The registry of a measurement network smaller than the launch set: one to seven project
    /// operators in the lowest places of the Home stage and the other places vacant. Never a
    /// real chain's first block: [`Registry::genesis`] is, and it takes exactly seven. Such a
    /// network cannot leave Home, because the move to Spread asks for all seven places.
    pub fn genesis_local(
        chain_id: [u8; 32],
        rules: Rules,
        project_operators: Vec<(OperatorId, OperatorInfo)>,
        genesis_key: Vec<u8>,
    ) -> Result<Registry, Refusal> {
        let n = project_operators.len();
        if n == GENESIS_PLACES {
            return Registry::genesis(chain_id, rules, project_operators, genesis_key);
        }
        if n == 0 || n > GENESIS_PLACES {
            return Err(Refusal::GenesisCount);
        }
        // Fill the set to seven with stand-ins, build the real genesis, then vacate them.
        let mut padded = project_operators;
        let real: BTreeSet<OperatorId> = padded.iter().map(|(id, _)| *id).collect();
        if real.len() != n {
            return Err(Refusal::GenesisCount);
        }
        let mut filler = 0u8;
        while padded.len() < GENESIS_PLACES {
            let id = [0xff - filler; 32];
            filler += 1;
            if real.contains(&id) {
                return Err(Refusal::GenesisCount);
            }
            let info = OperatorInfo {
                account: id,
                host: 0,
                country: *b"--",
                gateway: String::new(),
            };
            padded.push((id, info));
        }
        let mut registry = Registry::genesis(chain_id, rules, padded, genesis_key)?;
        registry.operators.retain(|id, _| real.contains(id));
        let set: Vec<OperatorId> = registry.operators.keys().copied().collect();
        registry.places = (0..GENESIS_PLACES)
            .map(|place| set.get(place).copied())
            .collect();
        for (place, id) in set.iter().enumerate() {
            let op = registry.operators.get_mut(id).expect("just listed");
            op.status = Status::Seated {
                place: place as u8,
                drawn_until_week: None,
            };
        }
        registry.terms[0].set = set;
        Ok(registry)
    }

    /// The nonce an operator's next signed input must carry; 0 for one not yet registered.
    pub fn nonce_of(&self, id: &OperatorId) -> u64 {
        self.operators.get(id).map_or(0, |op| op.nonce)
    }

    // ---------------------------------------------------------------- reading

    /// The operators that hold a place, ascending. This is the consensus participant set, and it
    /// changes only when a ceremony completes.
    pub fn seated(&self) -> Vec<OperatorId> {
        let mut set: Vec<OperatorId> = self.places.iter().flatten().copied().collect();
        set.sort_unstable();
        set
    }

    /// The quorum of the seated set: `n - f`.
    pub fn quorum(&self) -> u32 {
        quorum_of(self.places.iter().flatten().count())
    }

    /// The current term.
    pub fn term(&self) -> &Term {
        self.terms.last().expect("a registry has its first term")
    }

    /// The term whose key signs the block at `height`.
    pub fn term_at(&self, height: u64) -> &Term {
        self.terms
            .iter()
            .rev()
            .find(|term| term.start_height <= height)
            .unwrap_or(&self.terms[0])
    }

    /// Who a place pays.
    pub fn holder(&self, place: u8) -> Holder {
        self.holder_of(self.places.get(place as usize).copied().flatten())
    }

    fn holder_of(&self, id: Option<OperatorId>) -> Holder {
        match id.and_then(|id| self.operators.get(&id)) {
            None => Holder::Empty,
            Some(op) if op.project => Holder::Project,
            Some(op) => Holder::Outsider(op.account),
        }
    }

    /// The share of a place's pay its measured duties earn, in basis points: the leader turns it
    /// took, times its gateway figure (GDD 10.3: "Pay scales with two measured duties"). An empty
    /// place earns nothing; a place with no turn yet is counted as having taken them all.
    pub fn duty_bps(&self, place: u8) -> u16 {
        let Some(op) = self
            .places
            .get(place as usize)
            .copied()
            .flatten()
            .and_then(|id| self.operators.get(&id))
        else {
            return 0;
        };
        let taken = if op.leader_turns == 0 {
            u128::from(BPS)
        } else {
            u128::from(op.leader_turns - op.leader_missed) * u128::from(BPS)
                / u128::from(op.leader_turns)
        };
        (taken * u128::from(op.gateway_bps) / u128::from(BPS)) as u16
    }

    /// The fewest hosting providers, and the fewest countries, whose places together could halt
    /// the chain: `f + 1` places (GDD 10.3, "What anyone can check about the set").
    pub fn smallest_halting_group(&self) -> (u32, u32) {
        let n = self.places.iter().flatten().count();
        self.smallest_group(faults(n) + 1)
    }

    /// The fewest hosting providers, and the fewest countries, whose places together could sign:
    /// a quorum of places (GDD 10.3, "What anyone can check about the set").
    pub fn smallest_signing_group(&self) -> (u32, u32) {
        self.smallest_group(self.quorum())
    }

    fn smallest_group(&self, need: u32) -> (u32, u32) {
        let mut hosts: BTreeMap<u32, u32> = BTreeMap::new();
        let mut countries: BTreeMap<[u8; 2], u32> = BTreeMap::new();
        for op in self
            .places
            .iter()
            .flatten()
            .filter_map(|id| self.operators.get(id))
        {
            *hosts.entry(op.host).or_default() += 1;
            *countries.entry(op.country).or_default() += 1;
        }
        fn fewest(mut sizes: Vec<u32>, need: u32) -> u32 {
            sizes.sort_unstable_by(|a, b| b.cmp(a));
            let mut held = 0;
            let mut groups = 0;
            for size in sizes {
                if held >= need {
                    break;
                }
                held += size;
                groups += 1;
            }
            groups
        }
        (
            fewest(hosts.into_values().collect(), need),
            fewest(countries.into_values().collect(), need),
        )
    }

    /// The seated operators that may still act: those not removed.
    fn active(&self) -> BTreeSet<OperatorId> {
        self.places
            .iter()
            .flatten()
            .filter(|id| self.operators.get(*id).is_some_and(|op| !op.removed()))
            .copied()
            .collect()
    }

    /// The stage the next stage ceremony leads to: the pending stage, or the current one.
    fn target(&self) -> Stage {
        self.pending.stage.unwrap_or(self.stage)
    }

    /// Whether the operator's record meets `days` on the bench at the availability mark
    /// (GDD 10.3: "90 days at 99% availability") on `day`.
    fn eligible(&self, op: &Operator, days: u64, day: u64) -> Result<(), Refusal> {
        let record = days.min(self.rules.bench_days) as usize;
        if day.saturating_sub(op.joined_day) < days || op.availability.len() < record {
            return Err(Refusal::BenchDays);
        }
        let sum: u64 = op.availability.iter().map(|f| u64::from(*f)).sum();
        let mark = u64::from(self.rules.bench_availability_bps) * op.availability.len() as u64;
        if op.availability.is_empty() || sum < mark {
            return Err(Refusal::Availability);
        }
        Ok(())
    }

    // ------------------------------------------------------------- projection

    /// The project operators that give up their place when the pending stage begins.
    fn give_ups(&self) -> BTreeSet<OperatorId> {
        self.pending
            .leave
            .iter()
            .filter(|id| {
                self.operators
                    .get(*id)
                    .is_some_and(|op| op.project && !op.removed())
            })
            .copied()
            .collect()
    }

    /// The week a drawn operator's term ends; operators not yet seated sort last.
    fn drawn_until(&self, id: &OperatorId) -> u64 {
        match self.operators.get(id).map(|op| op.status) {
            Some(Status::Seated {
                drawn_until_week: Some(week),
                ..
            }) => week,
            _ => u64::MAX,
        }
    }

    /// Ends drawn terms early until the drawn places are at most `f` of the set, so that the
    /// drawn places alone can neither halt nor sign (GDD 10.3, finding 4). The term that ends
    /// soonest goes first; of equals, the highest place.
    fn trim_drawn(&self, places: &mut [Option<OperatorId>], rule: &StageRule) {
        loop {
            let n = places.iter().flatten().count();
            let drawn: Vec<(u64, std::cmp::Reverse<usize>)> = places
                .iter()
                .enumerate()
                .skip(rule.tenured as usize)
                .filter_map(|(place, id)| {
                    id.as_ref()
                        .map(|id| (self.drawn_until(id), std::cmp::Reverse(place)))
                })
                .collect();
            if drawn.len() <= faults(n) as usize {
                return;
            }
            let (_, std::cmp::Reverse(place)) =
                drawn.into_iter().min().expect("drawn is not empty");
            places[place] = None;
        }
    }

    /// The places with every pending change applied, under the target stage's rule.
    fn full_projection(&self) -> Vec<Option<OperatorId>> {
        let rule = self.target().rule();
        let mut places = self.places.clone();
        places.resize(rule.places as usize, None);
        for slot in places.iter_mut() {
            if slot.is_some_and(|id| self.pending.leave.contains(&id)) {
                *slot = None;
            }
        }
        for (&place, &id) in &self.pending.join {
            let place = place as usize;
            if place >= places.len() || places[place].is_some() {
                continue;
            }
            // A drawn operator given tenure moves; it does not hold two places.
            if let Some(old) = places.iter().position(|slot| *slot == Some(id)) {
                places[old] = None;
            }
            places[place] = Some(id);
        }
        self.trim_drawn(&mut places, &rule);
        places
    }

    /// The places as the next ceremony would leave them.
    ///
    /// With no stage pending, every pending change applies. With a stage pending, the ceremony
    /// begins it only when every tenured place of the new stage is filled; until then a ceremony
    /// (a slashing's rekey, a removal's reshare) only takes out those that leave, and the
    /// project's give-ups and every admission wait for the stage.
    fn projection(&self) -> Projection {
        let full = self.full_projection();
        let Some(to) = self.pending.stage else {
            return Projection {
                places: full,
                advancing: false,
            };
        };
        if full[..to.rule().tenured as usize]
            .iter()
            .all(Option::is_some)
        {
            return Projection {
                places: full,
                advancing: true,
            };
        }
        let give_ups = self.give_ups();
        let mut places = self.places.clone();
        for slot in places.iter_mut() {
            if slot.is_some_and(|id| self.pending.leave.contains(&id) && !give_ups.contains(&id)) {
                *slot = None;
            }
        }
        self.trim_drawn(&mut places, &self.stage.rule());
        Projection {
            places,
            advancing: false,
        }
    }

    /// Whether a ceremony is due, and among whom (GDD 10.4).
    ///
    /// A rekey when a pending stage has every tenured place filled, when a slashing asks for one,
    /// or at the Open stage when `rekey_weeks_open` weeks have passed since the last rekey. A
    /// reshare when the pending set differs from the seated set and nothing asks for a rekey.
    /// Otherwise `None`: there is no routine ceremony at any stage.
    pub fn plan(&self, ctx: Ctx) -> Option<Plan> {
        let projection = self.projection();
        let mut set: Vec<OperatorId> = projection.places.iter().flatten().copied().collect();
        set.sort_unstable();
        if set.is_empty() {
            return None;
        }
        let scheduled = self.stage == Stage::Open
            && (ctx.day / 7).saturating_sub(self.last_rekey_week) >= self.rules.rekey_weeks_open;
        let (kind, reason) = if projection.advancing {
            (Kind::Rekey, Reason::StageAdvance)
        } else if self.pending.rekey_forced {
            (Kind::Rekey, Reason::Slash)
        } else if scheduled {
            (Kind::Rekey, Reason::Scheduled)
        } else if set != self.seated() {
            (Kind::Reshare, Reason::SetChange)
        } else {
            return None;
        };
        Some(Plan {
            round: self.ceremony_round,
            kind,
            set,
            reason,
        })
    }

    // ------------------------------------------------------------------- caps

    /// Checks a set of places against a stage's caps (Validators 6.1, "Caps") and the cap on
    /// drawn places per hosting network. `moved` reads one operator at a host and country other
    /// than the ones on record.
    fn check_caps(
        &self,
        places: &[Option<OperatorId>],
        rule: &StageRule,
        moved: Option<(OperatorId, u32, [u8; 2])>,
    ) -> Result<(), Refusal> {
        let mut hosts: BTreeMap<u32, u32> = BTreeMap::new();
        let mut drawn_hosts: BTreeMap<u32, u32> = BTreeMap::new();
        let mut countries: BTreeMap<[u8; 2], u32> = BTreeMap::new();
        let mut project = 0u32;
        for (place, id) in places.iter().enumerate() {
            let Some(id) = id else { continue };
            let Some(op) = self.operators.get(id) else {
                continue;
            };
            let (host, country) = match moved {
                Some((who, host, country)) if who == *id => (host, country),
                _ => (op.host, op.country),
            };
            *hosts.entry(host).or_default() += 1;
            *countries.entry(country).or_default() += 1;
            if place >= rule.tenured as usize {
                *drawn_hosts.entry(host).or_default() += 1;
            }
            project += u32::from(op.project);
        }
        if hosts.values().any(|n| *n > u32::from(rule.host_cap)) {
            return Err(Refusal::HostCap);
        }
        if countries.values().any(|n| *n > u32::from(rule.country_cap)) {
            return Err(Refusal::CountryCap);
        }
        if project > u32::from(rule.project) {
            return Err(Refusal::ProjectCap);
        }
        if drawn_hosts
            .values()
            .any(|n| *n > u32::from(self.rules.drawn_host_cap))
        {
            return Err(Refusal::DrawnHostCap);
        }
        Ok(())
    }

    /// The number of hosting providers and of countries a set of places is on.
    fn spread(
        &self,
        places: &[Option<OperatorId>],
        moved: Option<(OperatorId, u32, [u8; 2])>,
    ) -> (usize, usize) {
        let mut hosts = BTreeSet::new();
        let mut countries = BTreeSet::new();
        for id in places.iter().flatten() {
            let Some(op) = self.operators.get(id) else {
                continue;
            };
            let (host, country) = match moved {
                Some((who, host, country)) if who == *id => (host, country),
                _ => (op.host, op.country),
            };
            hosts.insert(host);
            countries.insert(country);
        }
        (hosts.len(), countries.len())
    }

    /// Whether two operators are placed together by the validators' own round-trip times
    /// (GDD 10.3, "Wins are capped by what is measured").
    ///
    /// This crate's rule, where the design gives none: at least a quorum of the seated operators
    /// have measured both, and every one of them saw the two within `cluster_ms` of each other.
    fn together(&self, a: &OperatorId, b: &OperatorId, reporters: &BTreeSet<OperatorId>) -> bool {
        let mut both = 0u32;
        for reporter in reporters {
            if reporter == a || reporter == b {
                continue;
            }
            let (Some(ra), Some(rb)) = (
                self.rtt.get(&(*reporter, *a)),
                self.rtt.get(&(*reporter, *b)),
            ) else {
                continue;
            };
            if ra.abs_diff(*rb) > self.rules.cluster_ms {
                return false;
            }
            both += 1;
        }
        both > 0 && both >= self.quorum()
    }

    /// The number of drawn operators in `candidate`'s cluster, itself included: the connected
    /// component of [`Self::together`] among the drawn places.
    fn cluster_size(&self, drawn: &[OperatorId], candidate: &OperatorId) -> usize {
        let reporters = self.active();
        let mut cluster = vec![*candidate];
        let mut next = 0;
        while next < cluster.len() {
            let at = cluster[next];
            for other in drawn {
                if !cluster.contains(other) && self.together(&at, other, &reporters) {
                    cluster.push(*other);
                }
            }
            next += 1;
        }
        cluster.len()
    }

    // ------------------------------------------------------------------ apply

    /// Applies one input.
    ///
    /// A refusal leaves the state as it was, with one exception that mirrors the money kernel's
    /// rule: once a signed input's nonce was the right one, it is spent, whatever else the input
    /// was refused for.
    pub fn apply(&mut self, ctx: Ctx, input: Input) -> Result<Vec<Event>, Refusal> {
        self.spend_nonce(&input)?;
        let mut next = self.clone();
        let events = next.step(ctx, input)?;
        *self = next;
        Ok(events)
    }

    /// Checks a signed input's nonce and spends it. An operator not yet registered has nonce 0
    /// and nothing to spend.
    fn spend_nonce(&mut self, input: &Input) -> Result<(), Refusal> {
        let (signer, nonce) = match input {
            Input::Register { signer, nonce, .. }
            | Input::Update { signer, nonce, .. }
            | Input::Probe { signer, nonce, .. }
            | Input::Vote { signer, nonce, .. } => (signer, *nonce),
            _ => return Ok(()),
        };
        match self.operators.get_mut(signer) {
            Some(op) => {
                if op.nonce != nonce {
                    return Err(Refusal::Nonce {
                        expected: op.nonce,
                        got: nonce,
                    });
                }
                op.nonce += 1;
                Ok(())
            }
            None if matches!(input, Input::Register { .. }) => {
                if nonce != 0 {
                    return Err(Refusal::Nonce {
                        expected: 0,
                        got: nonce,
                    });
                }
                Ok(())
            }
            None => Err(Refusal::UnknownOperator),
        }
    }

    /// A signer that is registered and not removed.
    fn signer(&self, id: &OperatorId) -> Result<&Operator, Refusal> {
        let op = self.operators.get(id).ok_or(Refusal::UnknownOperator)?;
        if op.removed() {
            return Err(Refusal::RemovedOperator);
        }
        Ok(op)
    }

    /// A signer that holds a place and is not removed.
    fn seated_signer(&self, id: &OperatorId) -> Result<(), Refusal> {
        self.signer(id)?;
        if !self.places.contains(&Some(*id)) {
            return Err(Refusal::NotSeated);
        }
        Ok(())
    }

    fn step(&mut self, ctx: Ctx, input: Input) -> Result<Vec<Event>, Refusal> {
        match input {
            Input::Register { signer, info, .. } => self.register(ctx, signer, info),
            Input::Update {
                signer,
                host,
                country,
                gateway,
                ..
            } => self.update(signer, host, country, gateway),
            Input::Probe {
                signer,
                target,
                up_bps,
                rtt_ms,
                ..
            } => self.probe(signer, target, up_bps, rtt_ms),
            Input::Vote { signer, motion, .. } => self.vote(ctx, signer, motion),
            Input::CloseDay { beacon } => self.close_day(ctx, beacon),
            Input::Slash { operator } => self.slash(operator),
            Input::LeaderTurn { place, taken } => {
                let op = self.place_holder(place)?;
                op.leader_turns += 1;
                op.leader_missed += u64::from(!taken);
                Ok(Vec::new())
            }
            Input::Gateway { place, bps } => {
                if bps > BPS {
                    return Err(Refusal::BadFigure);
                }
                self.place_holder(place)?.gateway_bps = bps;
                Ok(Vec::new())
            }
            Input::Ceremony(outcome) => self.ceremony(ctx, outcome),
            Input::Handoff(handoff) => self.handoff(handoff),
        }
    }

    fn place_holder(&mut self, place: u8) -> Result<&mut Operator, Refusal> {
        let slot = self
            .places
            .get(place as usize)
            .ok_or(Refusal::NoSuchPlace)?;
        let id = slot.ok_or(Refusal::VacantPlace)?;
        self.operators.get_mut(&id).ok_or(Refusal::VacantPlace)
    }

    fn register(
        &mut self,
        ctx: Ctx,
        signer: OperatorId,
        info: OperatorInfo,
    ) -> Result<Vec<Event>, Refusal> {
        if let Some(op) = self.operators.get(&signer) {
            return Err(if op.removed() {
                Refusal::RemovedOperator
            } else {
                Refusal::AlreadyRegistered
            });
        }
        if info.gateway.len() > GATEWAY_MAX {
            return Err(Refusal::GatewayTooLong);
        }
        let mut op = Operator::new(info, false, Status::Bench, ctx.day);
        op.nonce = 1;
        self.operators.insert(signer, op);
        Ok(vec![Event::Registered { operator: signer }])
    }

    /// An operator moves. A move by an operator that holds a place, or waits for one, must keep
    /// the caps of the stage it sits in and of the stage it is headed for, and may not take the
    /// set below the hosts and countries either stage asks.
    fn update(
        &mut self,
        signer: OperatorId,
        host: u32,
        country: [u8; 2],
        gateway: String,
    ) -> Result<Vec<Event>, Refusal> {
        self.signer(&signer)?;
        if gateway.len() > GATEWAY_MAX {
            return Err(Refusal::GatewayTooLong);
        }
        let moved = Some((signer, host, country));
        let full = self.full_projection();
        for (places, rule) in [
            (&self.places, self.stage.rule()),
            (&full, self.target().rule()),
        ] {
            if !places.contains(&Some(signer)) {
                continue;
            }
            self.check_caps(places, &rule, moved)?;
            let (hosts_before, countries_before) = self.spread(places, None);
            let (hosts, countries) = self.spread(places, moved);
            if hosts < rule.min_hosts as usize && hosts < hosts_before {
                return Err(Refusal::TooFewHosts);
            }
            if countries < rule.min_countries as usize && countries < countries_before {
                return Err(Refusal::TooFewCountries);
            }
        }
        let op = self.operators.get_mut(&signer).expect("the signer exists");
        op.host = host;
        op.country = country;
        op.gateway = gateway;
        Ok(vec![Event::Updated { operator: signer }])
    }

    fn probe(
        &mut self,
        signer: OperatorId,
        target: OperatorId,
        up_bps: u16,
        rtt_ms: u32,
    ) -> Result<Vec<Event>, Refusal> {
        self.seated_signer(&signer)?;
        if signer == target {
            return Err(Refusal::SelfProbe);
        }
        self.signer(&target)?;
        if up_bps > BPS {
            return Err(Refusal::BadFigure);
        }
        if self.probes.contains_key(&(signer, target)) {
            return Err(Refusal::AlreadyProbed);
        }
        self.probes.insert((signer, target), (up_bps, rtt_ms));
        Ok(Vec::new())
    }

    // ------------------------------------------------------------------ votes

    fn vote(
        &mut self,
        ctx: Ctx,
        signer: OperatorId,
        motion: Motion,
    ) -> Result<Vec<Event>, Refusal> {
        self.seated_signer(&signer)?;
        self.check_motion(ctx, &motion)?;
        let state = self.motions.entry(motion).or_insert_with(|| MotionState {
            opened_day: ctx.day,
            votes: BTreeSet::new(),
        });
        if !state.votes.insert(signer) {
            return Err(Refusal::AlreadyVoted);
        }
        let active = self.active();
        let votes = self.motions[&motion].votes.intersection(&active).count() as u32;
        if votes < self.quorum() {
            return Ok(vec![Event::Voted { motion, votes }]);
        }
        self.motions.remove(&motion);
        match motion {
            Motion::Admit { operator, place } => {
                self.pending.join.insert(place, operator);
            }
            Motion::Tenure { operator, place } => {
                self.pending.join.insert(place, operator);
                self.pending.leave.remove(&operator);
            }
            Motion::Advance { to } => {
                self.pending.stage = Some(to);
                // The project gives up its highest-numbered places down to the new stage's
                // share (GDD 10.3, the stage table, "The project's").
                let mut project: Vec<OperatorId> = self
                    .places
                    .iter()
                    .flatten()
                    .filter(|id| !self.pending.leave.contains(*id))
                    .filter(|id| self.operators.get(*id).is_some_and(|op| op.project))
                    .copied()
                    .collect();
                let keep = (to.rule().project as usize).min(project.len());
                self.pending.leave.extend(project.drain(keep..));
            }
        }
        Ok(vec![Event::MotionPassed { motion }])
    }

    /// Whether a motion could pass now. A vote for a motion that could not is refused.
    fn check_motion(&self, ctx: Ctx, motion: &Motion) -> Result<(), Refusal> {
        match *motion {
            Motion::Admit { operator, place } => {
                let rule = self.target().rule();
                let days = self
                    .rules
                    .admission_days(self.target())
                    .ok_or(Refusal::StageClosed)?;
                let op = self.signer(&operator)?;
                if op.status != Status::Bench {
                    return Err(Refusal::NotOnBench);
                }
                let mut places = self.vacancy(&operator, place, &rule)?;
                self.eligible(op, days, ctx.day)?;
                places[place as usize] = Some(operator);
                self.check_caps(&places, &rule, None)
            }
            Motion::Tenure { operator, place } => {
                let rule = self.target().rule();
                self.signer(&operator)?;
                let seat = self.places.iter().position(|slot| *slot == Some(operator));
                if !seat.is_some_and(|seat| seat >= self.stage.rule().tenured as usize) {
                    return Err(Refusal::NotDrawn);
                }
                self.vacancy(&operator, place, &rule).map(|_| ())
            }
            Motion::Advance { to } => {
                if self.pending.stage.is_some() {
                    return Err(Refusal::AdvancePending);
                }
                if self.stage.next() != Some(to) {
                    return Err(Refusal::NotNextStage);
                }
                self.ready(ctx, to).map_err(Refusal::NotReady)
            }
        }
    }

    /// Checks that `place` is a tenured place nobody holds or is promised, and that `operator`
    /// is not already waiting for one. Returns the projected places.
    fn vacancy(
        &self,
        operator: &OperatorId,
        place: u8,
        rule: &StageRule,
    ) -> Result<Vec<Option<OperatorId>>, Refusal> {
        if self.pending.join.values().any(|id| id == operator) {
            return Err(Refusal::AlreadyQueued);
        }
        if place >= rule.places {
            return Err(Refusal::NoSuchPlace);
        }
        if place >= rule.tenured {
            return Err(Refusal::NotTenuredPlace);
        }
        let mut places = self.full_projection();
        if places[place as usize].is_some() || self.pending.join.contains_key(&place) {
            return Err(Refusal::PlaceTaken);
        }
        // A drawn operator given tenure leaves its drawn place.
        for slot in places.iter_mut() {
            if *slot == Some(*operator) {
                *slot = None;
            }
        }
        Ok(places)
    }

    /// The structural readiness the registry can see for a stage (GDD 10.3, "Ready when, all
    /// of"). Watchers, income and test networks are not on chain and are not checked here.
    fn ready(&self, ctx: Ctx, to: Stage) -> Result<(), Unready> {
        let rule = to.rule();
        let staying: Vec<OperatorId> = self
            .places
            .iter()
            .flatten()
            .filter(|id| !self.pending.leave.contains(*id))
            .copied()
            .collect();
        let Some(days) = self.rules.admission_days(to) else {
            // Spread: the seven, on enough providers and countries, few enough on each.
            if staying.len() != rule.places as usize {
                return Err(Unready::Operators);
            }
            let places: Vec<Option<OperatorId>> = staying.iter().copied().map(Some).collect();
            let (hosts, countries) = self.spread(&places, None);
            if hosts < rule.min_hosts as usize {
                return Err(Unready::Hosts);
            }
            if countries < rule.min_countries as usize {
                return Err(Unready::Countries);
            }
            return self
                .check_caps(&places, &rule, None)
                .map_err(|_| Unready::HostCap);
        };

        // The project keeps its lowest places; the rest of the stage is for outsiders.
        let mut kept: BTreeMap<u32, u32> = BTreeMap::new();
        let mut project = 0;
        let mut outsiders: BTreeMap<u32, u32> = BTreeMap::new();
        let mut seated_outsiders = 0u32;
        for op in staying.iter().filter_map(|id| self.operators.get(id)) {
            if !op.project {
                *outsiders.entry(op.host).or_default() += 1;
                seated_outsiders += 1;
            } else if project < rule.project {
                *kept.entry(op.host).or_default() += 1;
                project += 1;
            }
        }
        let mut ready = seated_outsiders;
        let mut bench = 0u32;
        for op in self.operators.values() {
            if op.status != Status::Bench || op.project {
                continue;
            }
            bench += 1;
            if self.eligible(op, days, ctx.day).is_ok() {
                *outsiders.entry(op.host).or_default() += 1;
                ready += 1;
            }
        }
        let need = u32::from(rule.places - rule.project);
        if ready < need {
            return Err(Unready::Operators);
        }
        if to == Stage::SharedKey && self.clean_rehearsals < self.rules.rehearsals {
            return Err(Unready::Rehearsals);
        }
        let room: u32 = outsiders
            .iter()
            .map(|(host, n)| {
                let free = u32::from(rule.host_cap).saturating_sub(*kept.get(host).unwrap_or(&0));
                free.min(*n)
            })
            .sum();
        if room < need {
            return Err(Unready::HostCap);
        }
        if to == Stage::Open && seated_outsiders + bench < need + self.rules.open_bench_reserve {
            return Err(Unready::Bench);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- the day

    fn close_day(&mut self, ctx: Ctx, beacon: Option<[u8; 32]>) -> Result<Vec<Event>, Refusal> {
        if ctx.day <= self.closed_day {
            return Err(Refusal::DayAlreadyClosed);
        }
        self.closed_day = ctx.day;
        let mut events = vec![Event::DayClosed { day: ctx.day }];

        // Fold the day's reports: each operator's figure is the lower median of what the seated
        // operators reported, and 0 when nobody reported.
        let reporters = self.active();
        let mut figures: BTreeMap<OperatorId, Vec<u16>> = BTreeMap::new();
        for ((reporter, target), (up_bps, rtt_ms)) in std::mem::take(&mut self.probes) {
            if reporters.contains(&reporter) {
                figures.entry(target).or_default().push(up_bps);
                self.rtt.insert((reporter, target), rtt_ms);
            }
        }
        let keep = self.rules.bench_days as usize;
        for (id, op) in self.operators.iter_mut() {
            if op.removed() {
                continue;
            }
            let figure = figures.get_mut(id).map_or(0, |reports| {
                reports.sort_unstable();
                reports[(reports.len() - 1) / 2]
            });
            op.availability.push(figure);
            if op.availability.len() > keep {
                let excess = op.availability.len() - keep;
                op.availability.drain(..excess);
            }
        }

        let lapsed: Vec<Motion> = self
            .motions
            .iter()
            .filter(|(_, state)| ctx.day >= state.opened_day.saturating_add(self.rules.motion_days))
            .map(|(motion, _)| *motion)
            .collect();
        for motion in lapsed {
            self.motions.remove(&motion);
            events.push(Event::MotionExpired { motion });
        }

        if ctx.day.is_multiple_of(7) && self.stage.rule().drawn > 0 {
            let week = ctx.day / 7;
            events.push(match beacon {
                Some(beacon) => self.lot(beacon, week),
                None => Event::LotSkipped { week },
            });
        }
        Ok(events)
    }

    /// The tickets of a week's lot, lowest first: for every eligible bench operator,
    /// `SHA-256("draupnir/lot" || beacon || week as u64 big-endian || operator id)` (GDD 10.3:
    /// "a ticket computed from the chain's seed and each operator's identity. Anyone can
    /// recompute it").
    ///
    /// Eligible is: on the bench, not the project's, not already promised a place, with
    /// `bench_days` days at the availability mark on the week's first day.
    pub fn lot_tickets(&self, beacon: [u8; 32], week: u64) -> Vec<([u8; 32], OperatorId)> {
        let day = week.saturating_mul(7);
        let mut tickets: Vec<([u8; 32], OperatorId)> = self
            .operators
            .iter()
            .filter(|(id, op)| {
                op.status == Status::Bench
                    && !op.project
                    && !self.pending.join.values().any(|queued| queued == *id)
                    && self.eligible(op, self.rules.bench_days, day).is_ok()
            })
            .map(|(id, _)| {
                let ticket = Sha256::hash(&[LOT_DOMAIN, &beacon, &week.to_be_bytes(), id]);
                (ticket.0, *id)
            })
            .collect();
        tickets.sort_unstable();
        tickets
    }

    /// The weekly lot (GDD 10.3, "The lot"; Validators 6.1, "The draw"). Up to
    /// `lot_places_per_week` drawn places whose term has ended leave, and the lowest tickets that
    /// keep the caps take the vacant drawn places. Both are pending set changes.
    fn lot(&mut self, beacon: [u8; 32], week: u64) -> Event {
        let rule = self.stage.rule();
        let per_week = self.rules.lot_places_per_week as usize;

        let mut ending: Vec<(u64, usize, OperatorId)> = self
            .places
            .iter()
            .enumerate()
            .skip(rule.tenured as usize)
            .filter_map(|(place, id)| Some((self.drawn_until(id.as_ref()?), place, (*id)?)))
            .filter(|(until, _, id)| {
                *until <= week
                    && !self.pending.leave.contains(id)
                    && !self.pending.join.values().any(|queued| queued == id)
            })
            .collect();
        ending.sort_unstable();
        let left: Vec<OperatorId> = ending.into_iter().take(per_week).map(|e| e.2).collect();
        self.pending.leave.extend(left.iter().copied());

        let tickets = self.lot_tickets(beacon, week);
        let mut drawn = Vec::new();
        for (_, id) in &tickets {
            if drawn.len() == per_week {
                break;
            }
            let mut places = self.full_projection();
            let Some(place) = (rule.tenured as usize..places.len()).find(|p| places[*p].is_none())
            else {
                break;
            };
            places[place] = Some(*id);
            let seats: Vec<OperatorId> = places[rule.tenured as usize..]
                .iter()
                .flatten()
                .copied()
                .collect();
            // The drawn places stay at most f of the set, whatever the draw does.
            if seats.len() > faults(places.iter().flatten().count()) as usize {
                break;
            }
            if self.check_caps(&places, &rule, None).is_err()
                || self.cluster_size(&seats, id) > self.rules.drawn_cluster_cap as usize
            {
                continue;
            }
            self.pending.join.insert(place as u8, *id);
            drawn.push(*id);
        }
        Event::LotDrawn {
            week,
            left,
            drawn,
            tickets: tickets.len() as u32,
        }
    }

    // ---------------------------------------------------------------- removal

    fn slash(&mut self, operator: OperatorId) -> Result<Vec<Event>, Refusal> {
        self.signer(&operator)?;
        if !self.may_remove(&operator) {
            return Err(Refusal::SetFloor);
        }
        if self.places.contains(&Some(operator)) {
            self.pending.rekey_forced = true;
        }
        Ok(vec![self.remove(operator, Removal::Slashed)])
    }

    /// Whether removing `operator` by rule leaves the seated set able to act.
    ///
    /// Removal by rule stops at the quorum: a seated operator is removed only if a quorum of the
    /// seated set is still in good standing afterwards. Below that no motion could pass (a
    /// motion needs a quorum of the seated set), so nobody could be admitted to the places the
    /// removed leave; and with nobody in good standing no ceremony would ever be due, so the
    /// removed would hold the key for ever. Evidence against more operators than that means the
    /// fault assumption itself has failed, which no rule inside the chain can repair: it is a
    /// matter for the watchers and a new binary (GDD 10.6). An operator that holds no place can
    /// always be removed.
    fn may_remove(&self, operator: &OperatorId) -> bool {
        if !self.places.contains(&Some(*operator)) {
            return true;
        }
        let standing = self.active().len() as u32;
        standing > self.quorum().max(1)
    }

    /// Removes every operator whose share has been revealed in enough ceremonies, in key order,
    /// as far as [`Self::may_remove`] allows. One that cannot be removed yet keeps its count, and
    /// this runs again at every ceremony, so a held removal is applied at the first ceremony
    /// after which a quorum would still be in good standing without the operator: it is put
    /// off, never dropped.
    fn remove_revealed(&mut self) -> Vec<Event> {
        let due: Vec<OperatorId> = self
            .operators
            .iter()
            .filter(|(_, op)| !op.removed() && op.reveal_ceremonies >= self.rules.reveal_ceremonies)
            .map(|(id, _)| *id)
            .collect();
        let mut events = Vec::new();
        for operator in due {
            if self.may_remove(&operator) {
                events.push(self.remove(operator, Removal::Revealed));
            } else {
                events.push(Event::RemovalHeld {
                    operator,
                    removal: Removal::Revealed,
                });
            }
        }
        events
    }

    /// Removes an operator by rule. It leaves its place at the next ceremony, loses any place it
    /// was promised, and its votes and the motions about it are dropped.
    fn remove(&mut self, operator: OperatorId, removal: Removal) -> Event {
        if let Some(op) = self.operators.get_mut(&operator) {
            op.status = Status::Removed(removal);
        }
        if self.places.contains(&Some(operator)) {
            self.pending.leave.insert(operator);
        }
        self.pending.join.retain(|_, id| *id != operator);
        self.motions.retain(|motion, _| !motion.names(&operator));
        for state in self.motions.values_mut() {
            state.votes.remove(&operator);
        }
        self.void_ceremonies.remove(&operator);
        Event::Removed { operator, removal }
    }

    /// Tracks consecutive silent/void ceremonies below [`Stage::Minority`] per operator.
    ///
    /// An operator whose share is revealed in [`MAX_CONSECUTIVE_VOID_CEREMONIES`] consecutive
    /// void or failed ceremonies below [`Stage::Minority`] is automatically dropped from the next
    /// ceremony's set (subject to [`Self::may_remove`]), preventing a single silent validator at
    /// [`Stage::SharedKey`] from permanently vetoing rekeys.
    fn record_void_below_minority(&mut self, reveals: &[(OperatorId, u32)]) -> Vec<Event> {
        let silent: BTreeSet<OperatorId> = reveals
            .iter()
            .filter(|(_, by)| *by > 0)
            .map(|(player, _)| *player)
            .collect();
        if silent.is_empty() {
            return Vec::new();
        }
        // Any operator not silent in this ceremony breaks its consecutive streak.
        self.void_ceremonies.retain(|id, _| silent.contains(id));
        let mut events = Vec::new();
        for operator in silent {
            if self.operators.get(&operator).is_none_or(Operator::removed) {
                self.void_ceremonies.remove(&operator);
                continue;
            }
            let count = {
                let entry = self.void_ceremonies.entry(operator).or_insert(0);
                *entry = entry.saturating_add(1);
                *entry
            };
            if count >= MAX_CONSECUTIVE_VOID_CEREMONIES {
                if self.may_remove(&operator) {
                    events.push(self.remove(operator, Removal::Silent));
                    events.push(Event::SilentDropped {
                        operator,
                        void_ceremonies: count,
                    });
                } else {
                    events.push(Event::RemovalHeld {
                        operator,
                        removal: Removal::Silent,
                    });
                }
            }
        }
        events
    }

    // ------------------------------------------------------------- ceremonies

    fn ceremony(&mut self, ctx: Ctx, outcome: Outcome) -> Result<Vec<Event>, Refusal> {
        let round = outcome.round;
        if round != self.ceremony_round {
            return Err(Refusal::WrongRound);
        }
        let mut players = BTreeSet::new();
        for (player, _) in &outcome.reveals {
            if !players.insert(*player) {
                return Err(Refusal::BadReveals);
            }
            if !self.operators.contains_key(player) {
                return Err(Refusal::UnknownOperator);
            }
        }
        let published = outcome.reveals.iter().filter(|(_, n)| *n > 0).count();

        if outcome.kind == Kind::Rehearsal {
            self.ceremony_round += 1;
            let clean = outcome.ok && published == 0;
            if clean {
                self.clean_rehearsals = self.clean_rehearsals.saturating_add(1);
            }
            return Ok(vec![Event::RehearsalDone { round, clean }]);
        }

        let plan = self.plan(ctx).ok_or(Refusal::NotDue)?;
        if plan.kind != outcome.kind {
            return Err(Refusal::WrongKind);
        }
        if plan.set != outcome.new_set {
            return Err(Refusal::WrongSet);
        }
        if outcome.ok {
            let same = outcome.new_key == self.term().key;
            match outcome.kind {
                Kind::Reshare if !same => return Err(Refusal::KeyChanged),
                Kind::Rekey if same => return Err(Refusal::KeyUnchanged),
                _ => {}
            }
            // Above the previous takeover (0 for the first term), and not behind the chain.
            if outcome.takeover_height < ctx.height
                || outcome.takeover_height <= self.term().start_height.saturating_sub(1)
                || outcome.takeover_height == u64::MAX
            {
                return Err(Refusal::BadTakeover);
            }
        }

        let projection = self.projection();
        let stage = if projection.advancing {
            self.target()
        } else {
            self.stage
        };

        self.ceremony_round += 1;
        if !outcome.ok {
            let mut events = vec![Event::CeremonyFailed { round }];
            if stage < Stage::Minority {
                events.extend(self.record_void_below_minority(&outcome.reveals));
            }
            return Ok(events);
        }

        // A reshare is dealt by the old set and a rekey by the new one.
        let dealers = match outcome.kind {
            Kind::Reshare => self.places.iter().flatten().count(),
            _ => outcome.new_set.len(),
        };
        // Below the Minority stage a ceremony counts only if no share at all was published in
        // it; from Minority on, at most f players may have a published share (GDD 10.4).
        let allowed = if stage < Stage::Minority {
            0
        } else {
            faults(outcome.new_set.len()) as usize
        };
        let void = published > allowed;
        let mut events = if void {
            vec![Event::CeremonyVoid { round }]
        } else {
            self.void_ceremonies.clear();
            self.begin_term(ctx, projection, &outcome)
        };

        // A share revealed by f + 1 different dealers counts against its player; one dealer can
        // reveal a dealing the player did acknowledge, so fewer count against nobody.
        for (player, by) in &outcome.reveals {
            if *by <= faults(dealers) {
                continue;
            }
            let op = self.operators.get_mut(player).expect("checked above");
            op.reveal_ceremonies = op.reveal_ceremonies.saturating_add(1);
        }
        events.extend(self.remove_revealed());
        if void && stage < Stage::Minority {
            events.extend(self.record_void_below_minority(&outcome.reveals));
        }
        Ok(events)
    }

    /// A ceremony that counts: applies the pending changes to the places, advances the stage if
    /// one was pending and ready, and begins a term.
    fn begin_term(&mut self, ctx: Ctx, projection: Projection, outcome: &Outcome) -> Vec<Event> {
        let mut events = Vec::new();
        let old = std::mem::replace(&mut self.places, projection.places);
        let before: Vec<Holder> = old.iter().map(|id| self.holder_of(*id)).collect();

        if projection.advancing {
            self.stage = self.target();
            self.pending = Pending::default();
            events.push(Event::StageBegan { stage: self.stage });
        } else if self.pending.stage.is_some() {
            // The project's give-ups and every admission wait for the stage.
            self.pending.leave = self.give_ups();
        } else {
            self.pending.leave.clear();
            self.pending.join.clear();
        }
        if outcome.kind == Kind::Rekey {
            self.pending.rekey_forced = false;
            self.last_rekey_week = ctx.day / 7;
        }

        let tenured = self.stage.rule().tenured as usize;
        let term_end = (ctx.day / 7).saturating_add(self.rules.lot_term_weeks);
        for id in old.iter().flatten() {
            if !self.places.contains(&Some(*id)) {
                let op = self
                    .operators
                    .get_mut(id)
                    .expect("a seated operator exists");
                if !op.removed() {
                    op.status = Status::Bench;
                }
            }
        }
        for (place, id) in self.places.iter().enumerate() {
            let Some(op) = id.and_then(|id| self.operators.get_mut(&id)) else {
                continue;
            };
            let until = match op.status {
                Status::Removed(_) => continue,
                Status::Seated {
                    drawn_until_week, ..
                } => drawn_until_week,
                Status::Bench => None,
            };
            op.status = Status::Seated {
                place: place as u8,
                drawn_until_week: (place >= tenured).then(|| until.unwrap_or(term_end)),
            };
        }

        for place in 0..before.len().max(self.places.len()) {
            let was = before.get(place).copied().unwrap_or(Holder::Empty);
            let holder = self.holder(place as u8);
            if was != holder {
                events.push(Event::PlaceSet {
                    place: place as u8,
                    holder,
                });
            }
        }

        let number = self.term().number + 1;
        let start_height = outcome.takeover_height + 1;
        self.terms.push(Term {
            number,
            start_height,
            key: outcome.new_key.clone(),
            set: self.seated(),
            handoff: None,
        });
        events.push(Event::TermBegan {
            number,
            start_height,
            kind: outcome.kind,
        });
        events
    }

    /// Stores the handoff into the latest term, once it names that term exactly and its
    /// signatures hold against the term before (GDD 10.4, "A handoff").
    fn handoff(&mut self, handoff: Handoff) -> Result<Vec<Event>, Refusal> {
        let [.., previous, latest] = &self.terms[..] else {
            return Err(Refusal::NoHandoffDue);
        };
        if latest.handoff.is_some() {
            return Err(Refusal::NoHandoffDue);
        }
        if handoff.term != latest.number
            || handoff.new_key != latest.key
            || handoff.new_set != latest.set
            || handoff.takeover_height.checked_add(1) != Some(latest.start_height)
        {
            return Err(Refusal::HandoffMismatch);
        }
        handoff::verify(&handoff, &self.chain_id, previous.number, &previous.key)
            .map_err(Refusal::Handoff)?;
        let term = handoff.term;
        self.terms.last_mut().expect("checked above").handoff = Some(handoff);
        Ok(vec![Event::HandoffStored { term }])
    }

    // --------------------------------------------------------------- encoding

    /// The canonical bytes of the whole state.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.fixed(&self.chain_id);
        self.rules.write(&mut w);
        w.u8(self.stage.tag());
        w.count(self.operators.len());
        for (id, op) in &self.operators {
            w.fixed(id);
            op.write(&mut w);
        }
        w.count(self.places.len());
        for slot in &self.places {
            match slot {
                None => w.u8(0),
                Some(id) => {
                    w.u8(1);
                    w.fixed(id);
                }
            }
        }
        w.count(self.terms.len());
        for term in &self.terms {
            w.u64(term.number);
            w.u64(term.start_height);
            w.bytes(&term.key);
            w.count(term.set.len());
            for id in &term.set {
                w.fixed(id);
            }
            match &term.handoff {
                None => w.u8(0),
                Some(handoff) => {
                    w.u8(1);
                    w.bytes(&handoff.encode());
                }
            }
        }
        match self.pending.stage {
            None => w.u8(0),
            Some(stage) => {
                w.u8(1);
                w.u8(stage.tag());
            }
        }
        w.count(self.pending.join.len());
        for (place, id) in &self.pending.join {
            w.u8(*place);
            w.fixed(id);
        }
        w.count(self.pending.leave.len());
        for id in &self.pending.leave {
            w.fixed(id);
        }
        w.bool(self.pending.rekey_forced);
        w.count(self.motions.len());
        for (motion, state) in &self.motions {
            motion.write(&mut w);
            w.u64(state.opened_day);
            w.count(state.votes.len());
            for id in &state.votes {
                w.fixed(id);
            }
        }
        w.count(self.probes.len());
        for ((reporter, target), (up_bps, rtt_ms)) in &self.probes {
            w.fixed(reporter);
            w.fixed(target);
            w.u16(*up_bps);
            w.u32(*rtt_ms);
        }
        w.count(self.rtt.len());
        for ((reporter, target), rtt_ms) in &self.rtt {
            w.fixed(reporter);
            w.fixed(target);
            w.u32(*rtt_ms);
        }
        w.u64(self.ceremony_round);
        w.u32(self.clean_rehearsals);
        w.u64(self.last_rekey_week);
        w.u64(self.closed_day);
        w.count(self.void_ceremonies.len());
        for (id, count) in &self.void_ceremonies {
            w.fixed(id);
            w.u32(*count);
        }
        w.0
    }

    /// Reads a state. Refuses bytes that do not re-encode to themselves, so one state has one
    /// byte form.
    pub fn decode(bytes: &[u8]) -> Option<Registry> {
        let mut r = Reader(bytes);
        let chain_id = r.arr()?;
        let rules = Rules::read(&mut r)?;
        let stage = Stage::from_tag(r.u8()?)?;
        let mut operators = BTreeMap::new();
        for _ in 0..r.count(32)? {
            operators.insert(r.arr()?, Operator::read(&mut r)?);
        }
        let n = r.count(1)?;
        let mut places = Vec::with_capacity(n);
        for _ in 0..n {
            places.push(match r.u8()? {
                0 => None,
                1 => Some(r.arr()?),
                _ => return None,
            });
        }
        let n = r.count(8)?;
        let mut terms = Vec::with_capacity(n);
        for _ in 0..n {
            let number = r.u64()?;
            let start_height = r.u64()?;
            let key = r.bytes()?;
            let members = r.count(32)?;
            let mut set = Vec::with_capacity(members);
            for _ in 0..members {
                set.push(r.arr()?);
            }
            let handoff = match r.u8()? {
                0 => None,
                1 => Some(Handoff::decode(&r.bytes()?)?),
                _ => return None,
            };
            terms.push(Term {
                number,
                start_height,
                key,
                set,
                handoff,
            });
        }
        if terms.is_empty() {
            return None;
        }
        let mut pending = Pending {
            stage: match r.u8()? {
                0 => None,
                1 => Some(Stage::from_tag(r.u8()?)?),
                _ => return None,
            },
            ..Pending::default()
        };
        for _ in 0..r.count(33)? {
            pending.join.insert(r.u8()?, r.arr()?);
        }
        for _ in 0..r.count(32)? {
            pending.leave.insert(r.arr()?);
        }
        pending.rekey_forced = r.bool()?;
        let mut motions = BTreeMap::new();
        for _ in 0..r.count(14)? {
            let motion = Motion::read(&mut r)?;
            let opened_day = r.u64()?;
            let mut votes = BTreeSet::new();
            for _ in 0..r.count(32)? {
                votes.insert(r.arr()?);
            }
            motions.insert(motion, MotionState { opened_day, votes });
        }
        let mut probes = BTreeMap::new();
        for _ in 0..r.count(70)? {
            probes.insert((r.arr()?, r.arr()?), (r.u16()?, r.u32()?));
        }
        let mut rtt = BTreeMap::new();
        for _ in 0..r.count(68)? {
            rtt.insert((r.arr()?, r.arr()?), r.u32()?);
        }
        let ceremony_round = r.u64()?;
        let clean_rehearsals = r.u32()?;
        let last_rekey_week = r.u64()?;
        let closed_day = r.u64()?;
        let mut void_ceremonies = BTreeMap::new();
        for _ in 0..r.count(36)? {
            let id = r.arr()?;
            let count = r.u32()?;
            if count == 0 {
                return None;
            }
            void_ceremonies.insert(id, count);
        }
        let registry = Registry {
            chain_id,
            rules,
            stage,
            operators,
            places,
            terms,
            pending,
            motions,
            probes,
            rtt,
            ceremony_round,
            clean_rehearsals,
            last_rekey_week,
            closed_day,
            void_ceremonies,
        };
        (r.done() && registry.encode() == bytes).then_some(registry)
    }

    /// The state's root: SHA-256 over its canonical bytes.
    pub fn root(&self) -> [u8; 32] {
        Sha256::hash(&[&self.encode()]).0
    }
}
