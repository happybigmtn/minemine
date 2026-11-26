//! Tests of the registry: one for every rule and every refusal (GDD 10.3, 10.4; Validators 6.1).

use crate::{
    handoff::{HandoffError, KeyChain, OperatorId},
    handoff_tests::{build, deal, group_key, id_of, Deal, CHAIN},
    registry::*,
};
use commonware_cryptography::{ed25519, Hasher, Sha256, Signer};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

// ------------------------------------------------------------------ the world

/// Outsiders registered by the stage fixtures: enough for Open's 29 and ten more on the bench.
pub(crate) const OUTSIDERS: u64 = 45;

fn secret_project(i: u64) -> ed25519::PrivateKey {
    ed25519::PrivateKey::from_seed(1 + i)
}

fn secret_outsider(i: u64) -> ed25519::PrivateKey {
    ed25519::PrivateKey::from_seed(100 + i)
}

/// The identity key behind an operator id, for signing handoffs.
fn secret(id: &OperatorId) -> ed25519::PrivateKey {
    (0..7)
        .map(secret_project)
        .chain((0..60).map(secret_outsider))
        .find(|key| id_of(key) == *id)
        .expect("a test operator")
}

pub(crate) fn outsider(i: u64) -> OperatorId {
    id_of(&secret_outsider(i))
}

fn account(i: u64) -> [u8; 32] {
    [(i + 1) as u8; 32]
}

fn beacon(day: u64) -> [u8; 32] {
    Sha256::hash(&[b"beacon", &day.to_be_bytes()]).0
}

/// A registry, the block it is at, and what a test needs to drive it.
#[derive(Clone)]
pub(crate) struct World {
    pub(crate) reg: Registry,
    pub(crate) ctx: Ctx,
    /// With real keys: the threshold key of every term.
    deals: Vec<Deal>,
    /// Round-trip times the seated operators report instead of the default.
    rtt: BTreeMap<OperatorId, u32>,
    /// Operators the seated operators find down.
    down: BTreeSet<OperatorId>,
}

impl World {
    /// The first block: seven project operators on one host in one country.
    pub(crate) fn genesis(real: bool) -> World {
        let deals = if real {
            vec![deal(1000, 7)]
        } else {
            Vec::new()
        };
        let key = deals.first().map_or(b"key-0".to_vec(), group_key);
        let operators = (0..7)
            .map(|i| {
                let info = OperatorInfo {
                    account: [0xEE; 32],
                    host: 1,
                    country: *b"aa",
                    gateway: format!("p{i}.example"),
                };
                (id_of(&secret_project(i)), info)
            })
            .collect();
        World {
            reg: Registry::genesis(CHAIN, Rules::settled(), operators, key).unwrap(),
            ctx: Ctx { height: 1, day: 0 },
            deals,
            rtt: BTreeMap::new(),
            down: BTreeSet::new(),
        }
    }

    /// The holder of a place.
    pub(crate) fn p(&self, place: usize) -> OperatorId {
        self.reg.places[place].expect("the place is held")
    }

    pub(crate) fn op(&self, id: &OperatorId) -> &Operator {
        &self.reg.operators[id]
    }

    fn nonce(&self, id: &OperatorId) -> u64 {
        self.reg.operators.get(id).map_or(0, |op| op.nonce)
    }

    pub(crate) fn apply(&mut self, input: Input) -> Result<Vec<Event>, Refusal> {
        self.reg.apply(self.ctx, input)
    }

    pub(crate) fn register_at(
        &mut self,
        i: u64,
        host: u32,
        country: [u8; 2],
    ) -> Result<Vec<Event>, Refusal> {
        let signer = outsider(i);
        self.apply(Input::Register {
            signer,
            nonce: self.nonce(&signer),
            info: OperatorInfo {
                account: account(i),
                host,
                country,
                gateway: format!("o{i}.example"),
            },
        })
    }

    /// Registers outsider `i`: two to a host, five to a country.
    pub(crate) fn register(&mut self, i: u64) -> Result<Vec<Event>, Refusal> {
        self.register_at(i, 100 + (i / 2) as u32, [b'b' + (i / 5) as u8, b'x'])
    }

    pub(crate) fn update(
        &mut self,
        signer: OperatorId,
        host: u32,
        country: [u8; 2],
    ) -> Result<Vec<Event>, Refusal> {
        self.apply(Input::Update {
            signer,
            nonce: self.nonce(&signer),
            host,
            country,
            gateway: "moved.example".into(),
        })
    }

    pub(crate) fn probe(
        &mut self,
        signer: OperatorId,
        target: OperatorId,
        up_bps: u16,
        rtt_ms: u32,
    ) -> Result<Vec<Event>, Refusal> {
        self.apply(Input::Probe {
            signer,
            nonce: self.nonce(&signer),
            target,
            up_bps,
            rtt_ms,
        })
    }

    pub(crate) fn vote(
        &mut self,
        signer: OperatorId,
        motion: Motion,
    ) -> Result<Vec<Event>, Refusal> {
        self.apply(Input::Vote {
            signer,
            nonce: self.nonce(&signer),
            motion,
        })
    }

    /// The seated operators that are not removed, by place.
    pub(crate) fn voters(&self) -> Vec<OperatorId> {
        self.reg
            .places
            .iter()
            .flatten()
            .filter(|id| !matches!(self.op(id).status, Status::Removed(_)))
            .copied()
            .collect()
    }

    /// Every seated operator votes until the motion passes.
    pub(crate) fn pass(&mut self, motion: Motion) -> Result<(), Refusal> {
        for voter in self.voters() {
            if self.vote(voter, motion)? == vec![Event::MotionPassed { motion }] {
                return Ok(());
            }
        }
        panic!("the motion did not pass");
    }

    /// One day: every seated operator reports on every other operator, then the day closes.
    pub(crate) fn next_day(&mut self, beacon: Option<[u8; 32]>) -> Vec<Event> {
        let targets: Vec<OperatorId> = self
            .reg
            .operators
            .iter()
            .filter(|(_, op)| !matches!(op.status, Status::Removed(_)))
            .map(|(id, _)| *id)
            .collect();
        for reporter in self.voters() {
            for (i, target) in targets.iter().enumerate() {
                if reporter == *target {
                    continue;
                }
                let up = if self.down.contains(target) {
                    0
                } else {
                    10_000
                };
                let rtt = self.rtt.get(target).copied().unwrap_or(10 + 5 * i as u32);
                self.probe(reporter, *target, up, rtt).unwrap();
            }
        }
        self.ctx.day += 1;
        self.ctx.height += 100;
        self.apply(Input::CloseDay { beacon }).unwrap()
    }

    /// `n` days, with the chain's seed given on every week boundary.
    pub(crate) fn days(&mut self, n: u64) -> Vec<Event> {
        let mut last = Vec::new();
        for _ in 0..n {
            let day = self.ctx.day + 1;
            last = self.next_day(day.is_multiple_of(7).then(|| beacon(day)));
        }
        last
    }

    /// Runs up to and through the next week boundary. Returns that day's events.
    pub(crate) fn run_to_week_boundary(&mut self) -> Vec<Event> {
        self.days(7 - self.ctx.day % 7)
    }

    /// The outcome a faithful ceremony would report for the plan now due.
    pub(crate) fn outcome(&self) -> Outcome {
        let plan = self.reg.plan(self.ctx).expect("a ceremony is due");
        let new_key = match plan.kind {
            Kind::Rekey => format!("key-{}", self.reg.terms.len()).into_bytes(),
            _ => self.reg.term().key.clone(),
        };
        Outcome {
            round: plan.round,
            kind: plan.kind,
            ok: true,
            new_set: plan.set,
            new_key,
            takeover_height: self.ctx.height,
            reveals: Vec::new(),
        }
    }

    pub(crate) fn run(&mut self, outcome: Outcome) -> Result<Vec<Event>, Refusal> {
        let result = self.apply(Input::Ceremony(outcome));
        self.ctx.height += 10;
        result
    }

    /// Runs the ceremony that is due, faithfully.
    pub(crate) fn ceremony(&mut self) -> Vec<Event> {
        let outcome = self.outcome();
        self.run(outcome).expect("a faithful ceremony is accepted")
    }

    /// With real keys: runs the ceremony that is due, then builds the handoff as the node would
    /// and gives it to the registry.
    fn ceremony_with_handoff(&mut self) -> (Vec<Event>, crate::Handoff) {
        let mut outcome = self.outcome();
        let old = self.deals.last().expect("real keys").clone();
        let new = match outcome.kind {
            Kind::Rekey => deal(
                1000 + self.reg.terms.len() as u64,
                outcome.new_set.len() as u32,
            ),
            _ => old.clone(),
        };
        outcome.new_key = group_key(&new);
        let takeover = outcome.takeover_height;
        let events = self.run(outcome).unwrap();
        let term = self.reg.term().clone();
        let signers: Vec<ed25519::PrivateKey> = term.set.iter().map(secret).collect();
        let handoff = build(&CHAIN, term.number, takeover, &old, term.key, &signers);
        self.deals.push(new);
        (events, handoff)
    }

    pub(crate) fn rehearse(&mut self, ok: bool, reveals: Vec<(OperatorId, u32)>) -> Vec<Event> {
        let outcome = Outcome {
            round: self.reg.ceremony_round,
            kind: Kind::Rehearsal,
            ok,
            new_set: self.reg.seated(),
            new_key: b"rehearsal".to_vec(),
            takeover_height: 0,
            reveals,
        };
        self.run(outcome).unwrap()
    }

    pub(crate) fn slash(&mut self, operator: OperatorId) -> Result<Vec<Event>, Refusal> {
        self.apply(Input::Slash { operator })
    }

    // -------------------------------------------------------- stage by stage

    /// The seven move onto four hosts in two countries, at most two to a host.
    fn spread_out(&mut self) {
        for (place, host) in [1, 1, 2, 2, 3, 3, 4].into_iter().enumerate() {
            let country = if place < 4 { *b"aa" } else { *b"ab" };
            self.update(self.p(place), host, country).unwrap();
        }
    }

    fn reach_spread(&mut self) {
        self.spread_out();
        self.pass(Motion::Advance { to: Stage::Spread }).unwrap();
        self.ceremony();
    }

    /// `n` outsiders register, two rehearsals run clean, 30 days pass and the set votes to
    /// advance to the Shared key stage.
    fn reach_pending_shared_key(&mut self, n: u64) {
        for i in 0..n {
            self.register(i).unwrap();
        }
        self.rehearse(true, Vec::new());
        self.rehearse(true, Vec::new());
        self.days(30);
        self.pass(Motion::Advance {
            to: Stage::SharedKey,
        })
        .unwrap();
    }

    fn admit(&mut self, outsiders: std::ops::Range<u64>, places: &[u8]) {
        for (i, place) in outsiders.zip(places) {
            let operator = outsider(i);
            self.pass(Motion::Admit {
                operator,
                place: *place,
            })
            .unwrap();
        }
    }

    fn reach_shared_key(&mut self) {
        self.admit(0..4, &[6, 7, 8, 9]);
        self.ceremony();
    }

    fn reach_minority(&mut self) {
        self.days(30);
        self.pass(Motion::Advance {
            to: Stage::Minority,
        })
        .unwrap();
        self.admit(4..9, &[4, 5, 10, 11, 12]);
        self.ceremony();
    }

    fn reach_open(&mut self) {
        self.days(30);
        self.pass(Motion::Advance { to: Stage::Open }).unwrap();
        self.admit(9..19, &[2, 3, 13, 14, 15, 16, 17, 18, 19, 20]);
        self.ceremony();
    }

    /// One week at Open: the lot at the boundary, then the ceremony it asks for.
    pub(crate) fn week(&mut self) -> Vec<Event> {
        let events = self.run_to_week_boundary();
        if self.reg.plan(self.ctx).is_some() {
            self.ceremony();
        }
        events
    }

    pub(crate) fn drawn(&self) -> Vec<OperatorId> {
        let tenured = self.reg.stage.rule().tenured as usize;
        self.reg.places[tenured..]
            .iter()
            .flatten()
            .copied()
            .collect()
    }
}

fn cached(cell: &'static OnceLock<World>, make: impl FnOnce() -> World) -> World {
    cell.get_or_init(make).clone()
}

/// At Spread.
pub(crate) fn spread() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = World::genesis(false);
        w.reach_spread();
        w
    })
}

/// At Spread on day 30, with the advance to Shared key voted and nobody admitted yet.
pub(crate) fn pending_shared_key() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = spread();
        w.reach_pending_shared_key(OUTSIDERS);
        w
    })
}

/// At Shared key on day 30: ten places, six the project's.
pub(crate) fn shared_key() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = pending_shared_key();
        w.reach_shared_key();
        w
    })
}

/// At Minority on day 60: thirteen places, four the project's.
pub(crate) fn minority() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = shared_key();
        w.reach_minority();
        w
    })
}

/// At Open on day 90: the 21 tenured places held, the ten drawn places empty.
pub(crate) fn open() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = minority();
        w.reach_open();
        w
    })
}

/// At Open after five weekly lots: all 31 places held.
pub(crate) fn open_full() -> World {
    static CELL: OnceLock<World> = OnceLock::new();
    cached(&CELL, || {
        let mut w = open();
        for _ in 0..5 {
            w.week();
        }
        w
    })
}

/// At Shared key with a tenured place vacant (its holder slashed and rekeyed out) and an
/// outsider admitted to it: a reshare is due.
fn reshare_due() -> World {
    let mut w = shared_key();
    w.slash(outsider(0)).unwrap();
    w.ceremony();
    w.pass(Motion::Admit {
        operator: outsider(4),
        place: 6,
    })
    .unwrap();
    w
}

fn removed(w: &World) -> Vec<OperatorId> {
    w.reg
        .operators
        .iter()
        .filter(|(_, op)| matches!(op.status, Status::Removed(_)))
        .map(|(id, _)| *id)
        .collect()
}

// -------------------------------------------------------------------- genesis

#[test]
fn genesis_seats_seven_project_operators_in_key_order() {
    let w = World::genesis(false);
    let r = &w.reg;
    assert_eq!(r.stage, Stage::Home);
    assert_eq!(r.places.len(), 7);
    let seated = r.seated();
    assert_eq!(seated.len(), 7);
    assert!(seated.windows(2).all(|pair| pair[0] < pair[1]));
    for (place, id) in seated.iter().enumerate() {
        assert_eq!(r.places[place], Some(*id), "places follow key order");
        let op = &r.operators[id];
        assert!(op.project);
        assert_eq!(
            op.status,
            Status::Seated {
                place: place as u8,
                drawn_until_week: None
            }
        );
        assert_eq!(r.holder(place as u8), Holder::Project);
    }
    assert_eq!(r.terms.len(), 1);
    assert_eq!(r.term().number, 0);
    assert_eq!(r.term().start_height, 0);
    assert_eq!(r.term().key, b"key-0");
    assert_eq!(r.term().set, seated);
    assert_eq!(r.quorum(), 5);
    assert_eq!(r.plan(w.ctx), None);
}

#[test]
fn genesis_refuses_any_number_of_operators_but_seven() {
    let info = || OperatorInfo {
        account: [0; 32],
        host: 1,
        country: *b"aa",
        gateway: String::new(),
    };
    let make = |n: u64| (0..n).map(|i| (outsider(i), info())).collect::<Vec<_>>();
    let genesis = |ops| Registry::genesis(CHAIN, Rules::settled(), ops, vec![1]);
    assert_eq!(genesis(make(6)).err(), Some(Refusal::GenesisCount));
    assert_eq!(genesis(make(8)).err(), Some(Refusal::GenesisCount));
    assert!(genesis(make(7)).is_ok());
    // Seven entries naming six operators are not seven operators.
    let mut repeated = make(7);
    repeated[6].0 = repeated[0].0;
    assert_eq!(genesis(repeated).err(), Some(Refusal::GenesisCount));
    let mut long = make(7);
    long[0].1.gateway = "g".repeat(GATEWAY_MAX + 1);
    assert_eq!(genesis(long).err(), Some(Refusal::GatewayTooLong));
}

#[test]
fn the_stage_rules_are_the_designs_table() {
    // GDD 10.3: places and the project's share, by stage.
    let table = [
        (Stage::Home, 7, 7),
        (Stage::Spread, 7, 7),
        (Stage::SharedKey, 10, 6),
        (Stage::Minority, 13, 4),
        (Stage::Open, 31, 2),
    ];
    for (stage, places, project) in table {
        let rule = stage.rule();
        assert_eq!((rule.places, rule.project), (places, project));
        assert_eq!(rule.tenured + rule.drawn, rule.places);
    }
    let spread = Stage::Spread.rule();
    assert_eq!(
        (spread.min_hosts, spread.min_countries, spread.host_cap),
        (4, 2, 2)
    );
    assert_eq!(Stage::Minority.rule().host_cap, 3);
    let open = Stage::Open.rule();
    assert_eq!((open.tenured, open.drawn), (21, 10));
    assert_eq!((open.host_cap, open.country_cap), (6, 10));
    // Ten is the number of faults 31 tolerates: the drawn alone can neither halt nor sign.
    assert_eq!(u32::from(open.drawn), (31 - 1) / 3);
    // The project can sign alone exactly at the first two stages, and halt alone up to the third.
    for (stage, places, project) in table {
        let f = (places - 1) / 3;
        let signs = project >= places - f;
        let halts = project > f;
        assert_eq!(signs, stage <= Stage::Spread, "{stage:?}");
        assert_eq!(halts, stage <= Stage::SharedKey, "{stage:?}");
    }
    assert_eq!(Stage::Home.next(), Some(Stage::Spread));
    assert_eq!(Stage::Open.next(), None);
}

#[test]
fn the_settled_rules_are_the_designs_figures() {
    let rules = Rules::settled();
    assert_eq!(rules.bench_days, 90);
    assert_eq!(rules.bench_availability_bps, 9_900);
    assert_eq!(rules.admission_days(Stage::Home), None);
    assert_eq!(rules.admission_days(Stage::Spread), None);
    assert_eq!(rules.admission_days(Stage::SharedKey), Some(30));
    assert_eq!(rules.admission_days(Stage::Minority), Some(60));
    assert_eq!(rules.admission_days(Stage::Open), Some(90));
    assert_eq!(rules.rehearsals, 2);
    assert_eq!(rules.open_bench_reserve, 10);
    assert_eq!((rules.lot_places_per_week, rules.lot_term_weeks), (2, 5));
    assert_eq!((rules.drawn_host_cap, rules.drawn_cluster_cap), (2, 2));
    assert_eq!(rules.cluster_ms, 2);
    assert_eq!(rules.rekey_weeks_open, 26);
    assert_eq!(rules.motion_days, 7);
    assert_eq!(rules.reveal_ceremonies, 2);
}

// --------------------------------------------------------------------- nonces

#[test]
fn a_wrong_nonce_is_refused_and_changes_nothing() {
    let mut w = World::genesis(false);
    let before = w.reg.clone();
    let signer = w.p(0);
    let result = w.apply(Input::Update {
        signer,
        nonce: 5,
        host: 9,
        country: *b"zz",
        gateway: String::new(),
    });
    assert_eq!(
        result,
        Err(Refusal::Nonce {
            expected: 0,
            got: 5
        })
    );
    assert_eq!(w.reg, before);
    // An operator that is not yet registered has nonce 0.
    let result = w.apply(Input::Register {
        signer: outsider(0),
        nonce: 1,
        info: OperatorInfo {
            account: [0; 32],
            host: 1,
            country: *b"aa",
            gateway: String::new(),
        },
    });
    assert_eq!(
        result,
        Err(Refusal::Nonce {
            expected: 0,
            got: 1
        })
    );
    assert_eq!(w.reg, before);
}

#[test]
fn a_refused_signed_input_spends_its_nonce_and_nothing_else() {
    let mut w = World::genesis(false);
    let signer = w.p(0);
    let before = w.reg.clone();
    assert_eq!(w.probe(signer, signer, 10_000, 1), Err(Refusal::SelfProbe));
    let mut expected = before;
    expected.operators.get_mut(&signer).unwrap().nonce = 1;
    assert_eq!(w.reg, expected);
    // The spent nonce cannot be used again.
    let replay = w.apply(Input::Probe {
        signer,
        nonce: 0,
        target: w.p(1),
        up_bps: 1,
        rtt_ms: 1,
    });
    assert_eq!(
        replay,
        Err(Refusal::Nonce {
            expected: 1,
            got: 0
        })
    );
}

#[test]
fn an_unknown_signer_is_refused() {
    let mut w = World::genesis(false);
    let stranger = outsider(0);
    let target = w.p(0);
    assert_eq!(
        w.probe(stranger, target, 1, 1),
        Err(Refusal::UnknownOperator)
    );
    assert_eq!(w.update(stranger, 1, *b"aa"), Err(Refusal::UnknownOperator));
    assert_eq!(
        w.vote(stranger, Motion::Advance { to: Stage::Spread }),
        Err(Refusal::UnknownOperator)
    );
}

// ------------------------------------------------------------------- register

#[test]
fn anyone_registers_onto_the_bench() {
    let mut w = World::genesis(false);
    w.ctx.day = 12;
    assert_eq!(
        w.register(0),
        Ok(vec![Event::Registered {
            operator: outsider(0)
        }])
    );
    let op = w.op(&outsider(0));
    assert_eq!(op.status, Status::Bench);
    assert!(!op.project);
    assert_eq!(op.joined_day, 12);
    assert_eq!(op.nonce, 1);
    assert_eq!(op.account, account(0));
    assert_eq!((op.host, op.country), (100, *b"bx"));
    // The bench is not the set.
    assert_eq!(w.reg.seated().len(), 7);
    assert_eq!(w.reg.plan(w.ctx), None);
}

#[test]
fn register_refuses_an_operator_already_registered() {
    let mut w = World::genesis(false);
    w.register(0).unwrap();
    assert_eq!(w.register(0), Err(Refusal::AlreadyRegistered));
    assert_eq!(w.op(&outsider(0)).nonce, 2, "the nonce was right, so spent");
}

#[test]
fn register_refuses_a_removed_operator() {
    let mut w = World::genesis(false);
    w.register(0).unwrap();
    w.slash(outsider(0)).unwrap();
    assert_eq!(w.register(0), Err(Refusal::RemovedOperator));
}

#[test]
fn register_and_update_refuse_a_gateway_over_64_bytes() {
    let mut w = World::genesis(false);
    let info = |gateway: String| OperatorInfo {
        account: [0; 32],
        host: 1,
        country: *b"aa",
        gateway,
    };
    let register = |w: &mut World, gateway: String| {
        w.apply(Input::Register {
            signer: outsider(0),
            nonce: 0,
            info: info(gateway),
        })
    };
    let before = w.reg.clone();
    assert_eq!(
        register(&mut w, "g".repeat(65)),
        Err(Refusal::GatewayTooLong)
    );
    assert_eq!(w.reg, before, "nothing is recorded for a refused stranger");
    assert!(register(&mut w, "g".repeat(64)).is_ok());

    let result = w.apply(Input::Update {
        signer: outsider(0),
        nonce: 1,
        host: 1,
        country: *b"aa",
        gateway: "g".repeat(65),
    });
    assert_eq!(result, Err(Refusal::GatewayTooLong));
}

// --------------------------------------------------------------------- update

#[test]
fn update_moves_an_operator() {
    let mut w = World::genesis(false);
    let id = w.p(3);
    assert_eq!(
        w.update(id, 42, *b"zz"),
        Ok(vec![Event::Updated { operator: id }])
    );
    let op = w.op(&id);
    assert_eq!((op.host, op.country), (42, *b"zz"));
    assert_eq!(op.gateway, "moved.example");
    assert_eq!(w.reg.plan(w.ctx), None, "a move is not a change of set");
}

#[test]
fn update_refuses_a_move_over_the_host_cap() {
    // Spread: at most two places on one provider.
    let mut w = spread();
    let id = w.p(6);
    assert_eq!(w.update(id, 1, *b"ab"), Err(Refusal::HostCap));
    assert_eq!(w.op(&id).host, 4);
    // A bench operator moves freely: it holds no place.
    w.register(0).unwrap();
    assert!(w.update(outsider(0), 1, *b"aa").is_ok());
}

#[test]
fn update_refuses_a_move_that_breaks_the_cap_of_the_stage_voted_for() {
    // At Home there is no cap, but once the set has voted for Spread the seven must stay spread
    // until the ceremony.
    let mut w = World::genesis(false);
    w.spread_out();
    w.pass(Motion::Advance { to: Stage::Spread }).unwrap();
    let id = w.p(6);
    assert_eq!(w.update(id, 1, *b"ab"), Err(Refusal::HostCap));
}

#[test]
fn update_refuses_a_move_over_the_country_cap() {
    // Open: at most ten places in one country.
    let mut w = open();
    for place in 0..10 {
        let id = w.p(place);
        let host = w.op(&id).host;
        w.update(id, host, *b"zz").unwrap();
    }
    let id = w.p(10);
    let host = w.op(&id).host;
    assert_eq!(w.update(id, host, *b"zz"), Err(Refusal::CountryCap));
}

#[test]
fn update_refuses_a_move_over_the_drawn_host_cap() {
    // No hosting network holds more than two drawn places.
    let mut w = open_full();
    let drawn = w.drawn();
    let country = |w: &World, id| w.op(id).country;
    w.update(drawn[0], 900, country(&w, &drawn[0])).unwrap();
    w.update(drawn[1], 900, country(&w, &drawn[1])).unwrap();
    assert_eq!(
        w.update(drawn[2], 900, country(&w, &drawn[2])),
        Err(Refusal::DrawnHostCap)
    );
    // A tenured operator may: the overall cap is six.
    let tenured = w.p(5);
    assert!(w.update(tenured, 900, country(&w, &tenured)).is_ok());
}

#[test]
fn update_refuses_a_move_that_leaves_too_few_hosts() {
    // With a place lost, a move can no longer be stopped by the cap of two, and is stopped by
    // the floor of four providers.
    let mut w = spread();
    w.slash(w.p(4)).unwrap();
    w.ceremony();
    let id = w.p(6);
    assert_eq!((w.op(&id).host, w.op(&w.p(5)).host), (4, 3));
    assert_eq!(w.update(id, 3, *b"ab"), Err(Refusal::TooFewHosts));
}

#[test]
fn update_refuses_a_move_that_leaves_too_few_countries() {
    let mut w = spread();
    for place in [4, 5] {
        let id = w.p(place);
        w.update(id, w.op(&id).host, *b"aa").unwrap();
    }
    let id = w.p(6);
    assert_eq!(w.update(id, 4, *b"aa"), Err(Refusal::TooFewCountries));
}

// --------------------------------------------------------------------- probes

#[test]
fn only_a_seated_operator_reports() {
    let mut w = World::genesis(false);
    w.register(0).unwrap();
    let target = w.p(0);
    assert_eq!(
        w.probe(outsider(0), target, 10_000, 5),
        Err(Refusal::NotSeated)
    );
}

#[test]
fn probe_refuses_a_report_on_oneself() {
    let mut w = World::genesis(false);
    let id = w.p(0);
    assert_eq!(w.probe(id, id, 10_000, 5), Err(Refusal::SelfProbe));
}

#[test]
fn probe_refuses_a_figure_above_ten_thousand() {
    let mut w = World::genesis(false);
    let (a, b) = (w.p(0), w.p(1));
    assert_eq!(w.probe(a, b, 10_001, 5), Err(Refusal::BadFigure));
    assert_eq!(w.probe(a, b, 10_000, 5), Ok(vec![]));
}

#[test]
fn probe_refuses_a_second_report_on_one_target_in_a_day() {
    let mut w = World::genesis(false);
    let (a, b, c) = (w.p(0), w.p(1), w.p(2));
    w.probe(a, b, 9_000, 5).unwrap();
    assert_eq!(w.probe(a, b, 10_000, 5), Err(Refusal::AlreadyProbed));
    // Another target, and another reporter, are other reports.
    w.probe(a, c, 9_000, 5).unwrap();
    w.probe(c, b, 9_000, 5).unwrap();
    // The next day it may report again.
    w.ctx.day += 1;
    w.apply(Input::CloseDay { beacon: None }).unwrap();
    assert_eq!(w.probe(a, b, 10_000, 5), Ok(vec![]));
}

#[test]
fn probe_refuses_an_unknown_or_removed_target() {
    let mut w = World::genesis(false);
    let a = w.p(0);
    assert_eq!(
        w.probe(a, outsider(0), 10_000, 5),
        Err(Refusal::UnknownOperator)
    );
    w.register(0).unwrap();
    w.slash(outsider(0)).unwrap();
    assert_eq!(
        w.probe(a, outsider(0), 10_000, 5),
        Err(Refusal::RemovedOperator)
    );
}

#[test]
fn the_days_figure_is_the_lower_median_and_zero_without_a_report() {
    let mut w = World::genesis(false);
    w.register(0).unwrap();
    w.register(1).unwrap();
    w.register(2).unwrap();
    // Four reports on outsider 0, three on outsider 1, none on outsider 2.
    for (place, up) in [(0, 10_000), (1, 7_000), (2, 9_000), (3, 8_000)] {
        w.probe(w.p(place), outsider(0), up, 20).unwrap();
    }
    for (place, up) in [(0, 10_000), (1, 100), (2, 9_950)] {
        w.probe(w.p(place), outsider(1), up, 30).unwrap();
    }
    w.ctx.day = 1;
    assert_eq!(
        w.apply(Input::CloseDay { beacon: None }),
        Ok(vec![Event::DayClosed { day: 1 }])
    );
    assert_eq!(w.op(&outsider(0)).availability, vec![8_000]);
    assert_eq!(w.op(&outsider(1)).availability, vec![9_950]);
    assert_eq!(w.op(&outsider(2)).availability, vec![0]);
    assert!(w.reg.probes.is_empty(), "the day's reports are folded");
    // The round-trip times are kept, by reporter and target.
    assert_eq!(w.reg.rtt[&(w.p(3), outsider(0))], 20);
    assert_eq!(w.reg.rtt[&(w.p(2), outsider(1))], 30);
    assert_eq!(w.reg.rtt.len(), 7);
}

#[test]
fn the_availability_record_keeps_ninety_days() {
    let mut w = World::genesis(false);
    w.register(0).unwrap();
    w.down.insert(outsider(0));
    w.days(5);
    w.down.clear();
    w.days(89);
    let record = &w.op(&outsider(0)).availability;
    assert_eq!(record.len(), 90);
    assert_eq!(&record[..2], &[0, 10_000], "the oldest days fall off");
    w.days(1);
    assert!(w.op(&outsider(0)).availability.iter().all(|f| *f == 10_000));
}

#[test]
fn a_day_closes_once() {
    let mut w = World::genesis(false);
    w.ctx.day = 3;
    w.apply(Input::CloseDay { beacon: None }).unwrap();
    assert_eq!(
        w.apply(Input::CloseDay { beacon: None }),
        Err(Refusal::DayAlreadyClosed)
    );
    w.ctx.day = 2;
    assert_eq!(
        w.apply(Input::CloseDay { beacon: None }),
        Err(Refusal::DayAlreadyClosed)
    );
    w.ctx.day = 4;
    assert!(w.apply(Input::CloseDay { beacon: None }).is_ok());
}

// ---------------------------------------------------------------------- votes

#[test]
fn only_a_seated_operator_votes() {
    let mut w = World::genesis(false);
    w.spread_out();
    w.register(0).unwrap();
    assert_eq!(
        w.vote(outsider(0), Motion::Advance { to: Stage::Spread }),
        Err(Refusal::NotSeated)
    );
}

#[test]
fn an_operator_votes_once_on_a_motion() {
    let mut w = World::genesis(false);
    w.spread_out();
    let motion = Motion::Advance { to: Stage::Spread };
    let voter = w.p(0);
    assert_eq!(
        w.vote(voter, motion),
        Ok(vec![Event::Voted { motion, votes: 1 }])
    );
    assert_eq!(w.vote(voter, motion), Err(Refusal::AlreadyVoted));
    assert_eq!(w.reg.motions[&motion].votes.len(), 1);
}

#[test]
fn a_motion_passes_at_the_quorum_and_not_before() {
    let mut w = World::genesis(false);
    w.spread_out();
    let motion = Motion::Advance { to: Stage::Spread };
    for place in 0..4 {
        assert_eq!(
            w.vote(w.p(place), motion),
            Ok(vec![Event::Voted {
                motion,
                votes: place as u32 + 1
            }])
        );
        assert_eq!(w.reg.pending.stage, None);
    }
    // Five of seven is the quorum.
    assert_eq!(
        w.vote(w.p(4), motion),
        Ok(vec![Event::MotionPassed { motion }])
    );
    assert_eq!(w.reg.pending.stage, Some(Stage::Spread));
    assert!(w.reg.motions.is_empty());
    assert_eq!(w.reg.stage, Stage::Home, "the stage waits for its ceremony");
}

#[test]
fn a_motion_lapses_after_seven_days() {
    let mut w = World::genesis(false);
    w.spread_out();
    let motion = Motion::Advance { to: Stage::Spread };
    for place in 0..4 {
        w.vote(w.p(place), motion).unwrap();
    }
    w.days(6);
    assert!(w.reg.motions.contains_key(&motion));
    let events = w.days(1);
    assert!(events.contains(&Event::MotionExpired { motion }));
    assert!(w.reg.motions.is_empty());
    // The four old votes are gone: a fifth vote opens a new motion with one vote.
    assert_eq!(
        w.vote(w.p(4), motion),
        Ok(vec![Event::Voted { motion, votes: 1 }])
    );
    assert_eq!(w.reg.motions[&motion].opened_day, 7);
}

#[test]
fn nobody_is_admitted_while_every_place_is_the_projects() {
    let mut w = spread();
    w.register(0).unwrap();
    w.days(30);
    let motion = Motion::Admit {
        operator: outsider(0),
        place: 6,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::StageClosed));
}

#[test]
fn admit_refuses_an_operator_that_is_not_on_the_bench() {
    let mut w = pending_shared_key();
    let seated = w.p(1);
    let motion = Motion::Admit {
        operator: seated,
        place: 7,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::NotOnBench));
    let unknown = Motion::Admit {
        operator: outsider(55),
        place: 7,
    };
    assert_eq!(w.vote(w.p(0), unknown), Err(Refusal::UnknownOperator));
}

#[test]
fn admit_refuses_too_few_days_on_the_bench() {
    let mut w = pending_shared_key();
    w.register(50).unwrap();
    w.days(29);
    let motion = Motion::Admit {
        operator: outsider(50),
        place: 7,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::BenchDays));
    w.days(1);
    assert!(w.vote(w.p(0), motion).is_ok(), "thirty days are enough");
}

#[test]
fn admit_refuses_availability_below_ninety_nine_percent() {
    let mut w = pending_shared_key();
    w.down.insert(outsider(0));
    w.days(1);
    w.down.clear();
    // One day down in 31 is 96.8%.
    let motion = Motion::Admit {
        operator: outsider(0),
        place: 7,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::Availability));
    // 99 good days in 100 would do; the record keeps 90, so the bad day must age out.
    w.days(89);
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::Availability));
    w.days(1);
    assert!(w.vote(w.p(0), motion).is_ok());
}

#[test]
fn admit_refuses_a_place_that_is_held_or_promised() {
    let mut w = pending_shared_key();
    let held = Motion::Admit {
        operator: outsider(0),
        place: 0,
    };
    assert_eq!(w.vote(w.p(0), held), Err(Refusal::PlaceTaken));
    w.admit(0..1, &[7]);
    let promised = Motion::Admit {
        operator: outsider(1),
        place: 7,
    };
    assert_eq!(w.vote(w.p(0), promised), Err(Refusal::PlaceTaken));
}

#[test]
fn admit_refuses_a_place_the_stage_does_not_have() {
    let mut w = pending_shared_key();
    let motion = Motion::Admit {
        operator: outsider(0),
        place: 10,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::NoSuchPlace));
}

#[test]
fn admit_refuses_a_drawn_place() {
    // At Open the places from 21 up are filled by the lot and by nothing else.
    let mut w = open();
    let motion = Motion::Admit {
        operator: outsider(30),
        place: 21,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::NotTenuredPlace));
}

#[test]
fn admit_refuses_an_operator_already_promised_a_place() {
    let mut w = pending_shared_key();
    w.admit(0..1, &[7]);
    let motion = Motion::Admit {
        operator: outsider(0),
        place: 8,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::AlreadyQueued));
}

#[test]
fn admit_refuses_a_fourth_place_on_one_host() {
    let mut w = pending_shared_key();
    // Outsiders 0 and 1 are on host 100; 2 and 3 move there.
    w.update(outsider(2), 100, *b"bx").unwrap();
    w.update(outsider(3), 100, *b"bx").unwrap();
    w.admit(0..3, &[6, 7, 8]);
    let motion = Motion::Admit {
        operator: outsider(3),
        place: 9,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::HostCap));
    // And an operator promised a place cannot move onto a full host.
    w.update(outsider(2), 101, *b"bx").unwrap();
    w.pass(motion).unwrap();
    assert_eq!(w.update(outsider(2), 100, *b"bx"), Err(Refusal::HostCap));
}

#[test]
fn admit_refuses_the_project_a_place_beyond_its_share() {
    // At Shared key the project holds six. The seventh project operator gave up its place and
    // sits on the bench; a vacancy cannot be given back to it.
    let mut w = shared_key();
    let gave_up = *w
        .reg
        .operators
        .iter()
        .find(|(_, op)| op.project && op.status == Status::Bench)
        .unwrap()
        .0;
    w.slash(outsider(0)).unwrap();
    w.ceremony();
    assert_eq!(w.reg.places[6], None);
    let motion = Motion::Admit {
        operator: gave_up,
        place: 6,
    };
    assert_eq!(w.vote(w.p(0), motion), Err(Refusal::ProjectCap));
}

#[test]
fn an_admission_changes_nothing_until_a_ceremony() {
    let mut w = pending_shared_key();
    let before = (w.reg.seated(), w.reg.places.clone(), w.reg.terms.clone());
    w.admit(0..4, &[6, 7, 8, 9]);
    assert_eq!(
        (w.reg.seated(), w.reg.places.clone(), w.reg.terms.clone()),
        before
    );
    assert_eq!(w.reg.stage, Stage::Spread);
    for i in 0..4 {
        assert_eq!(w.op(&outsider(i)).status, Status::Bench);
    }
    assert_eq!(w.reg.pending.join.len(), 4);
}

#[test]
fn a_vacancy_is_filled_by_vote_and_a_reshare_that_keeps_the_key() {
    let mut w = reshare_due();
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Reshare, Reason::SetChange));
    assert_eq!(plan.set.len(), 10);
    assert!(plan.set.contains(&outsider(4)));
    let key = w.reg.term().key.clone();
    let terms = w.reg.terms.len();
    let events = w.ceremony();
    assert_eq!(
        events,
        vec![
            Event::PlaceSet {
                place: 6,
                holder: Holder::Outsider(account(4))
            },
            Event::TermBegan {
                number: terms as u64,
                start_height: w.reg.term().start_height,
                kind: Kind::Reshare
            },
        ]
    );
    assert_eq!(w.reg.term().key, key, "a reshare keeps the key");
    assert_eq!(w.reg.places[6], Some(outsider(4)));
    assert_eq!(
        w.op(&outsider(4)).status,
        Status::Seated {
            place: 6,
            drawn_until_week: None
        }
    );
    assert_eq!(w.reg.pending, Pending::default());
    assert_eq!(w.reg.plan(w.ctx), None);
}

#[test]
fn advance_refuses_any_stage_but_the_next() {
    let mut w = World::genesis(false);
    for to in [Stage::Home, Stage::SharedKey, Stage::Minority, Stage::Open] {
        assert_eq!(
            w.vote(w.p(0), Motion::Advance { to }),
            Err(Refusal::NotNextStage)
        );
    }
    let mut w = open();
    for to in [Stage::Home, Stage::Open] {
        assert_eq!(
            w.vote(w.p(0), Motion::Advance { to }),
            Err(Refusal::NotNextStage)
        );
    }
}

#[test]
fn advance_refuses_while_an_advance_waits_for_its_ceremony() {
    let mut w = pending_shared_key();
    for to in [Stage::SharedKey, Stage::Minority] {
        assert_eq!(
            w.vote(w.p(0), Motion::Advance { to }),
            Err(Refusal::AdvancePending)
        );
    }
}

fn not_ready(w: &mut World, to: Stage) -> Option<Unready> {
    match w.vote(w.p(0), Motion::Advance { to }) {
        Err(Refusal::NotReady(unready)) => Some(unready),
        Ok(_) => None,
        Err(other) => panic!("unexpected refusal {other:?}"),
    }
}

#[test]
fn spread_is_not_ready_on_fewer_than_four_hosts() {
    let mut w = World::genesis(false);
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::Hosts));
    for (place, host) in [1, 1, 2, 2, 3, 3, 3].into_iter().enumerate() {
        w.update(w.p(place), host, *b"aa").unwrap();
    }
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::Hosts));
}

#[test]
fn spread_is_not_ready_in_fewer_than_two_countries() {
    let mut w = World::genesis(false);
    for (place, host) in [1, 1, 2, 2, 3, 3, 4].into_iter().enumerate() {
        w.update(w.p(place), host, *b"aa").unwrap();
    }
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::Countries));
    w.update(w.p(0), 1, *b"ab").unwrap();
    assert_eq!(not_ready(&mut w, Stage::Spread), None);
}

#[test]
fn spread_is_not_ready_with_three_places_on_one_host() {
    let mut w = World::genesis(false);
    for (place, host) in [1, 1, 1, 2, 3, 4, 4].into_iter().enumerate() {
        let country = if place < 4 { *b"aa" } else { *b"ab" };
        w.update(w.p(place), host, country).unwrap();
    }
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::HostCap));
}

#[test]
fn spread_is_not_ready_with_a_place_empty() {
    let mut w = World::genesis(false);
    w.spread_out();
    w.slash(w.p(6)).unwrap();
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::Operators));
    w.ceremony();
    assert_eq!(not_ready(&mut w, Stage::Spread), Some(Unready::Operators));
}

#[test]
fn shared_key_is_not_ready_without_four_operators_with_thirty_days() {
    let mut w = spread();
    w.rehearse(true, vec![]);
    w.rehearse(true, vec![]);
    for i in 0..3 {
        w.register(i).unwrap();
    }
    w.days(29);
    w.register(3).unwrap();
    w.days(1);
    // Three have thirty days; the fourth has one.
    assert_eq!(
        not_ready(&mut w, Stage::SharedKey),
        Some(Unready::Operators)
    );
    w.days(28);
    assert_eq!(
        not_ready(&mut w, Stage::SharedKey),
        Some(Unready::Operators)
    );
    w.days(1);
    assert_eq!(not_ready(&mut w, Stage::SharedKey), None);
}

#[test]
fn shared_key_is_not_ready_without_two_clean_rehearsals() {
    let mut w = spread();
    for i in 0..4 {
        w.register(i).unwrap();
    }
    w.days(30);
    assert_eq!(
        not_ready(&mut w, Stage::SharedKey),
        Some(Unready::Rehearsals)
    );
    w.rehearse(true, vec![]);
    // A rehearsal that failed, or published a share, is not clean.
    w.rehearse(false, vec![]);
    w.rehearse(true, vec![(outsider(0), 1)]);
    assert_eq!(
        not_ready(&mut w, Stage::SharedKey),
        Some(Unready::Rehearsals)
    );
    w.rehearse(true, vec![]);
    assert_eq!(not_ready(&mut w, Stage::SharedKey), None);
}

#[test]
fn shared_key_is_not_ready_when_the_candidates_cannot_fit_under_the_host_cap() {
    let mut w = spread();
    w.rehearse(true, vec![]);
    w.rehearse(true, vec![]);
    // Four candidates, all on host 1, where the project keeps two of its six places: the cap of
    // three leaves room for one.
    for i in 0..4 {
        w.register_at(i, 1, *b"bx").unwrap();
    }
    w.days(30);
    assert_eq!(not_ready(&mut w, Stage::SharedKey), Some(Unready::HostCap));
    for i in 1..4 {
        w.update(outsider(i), 200 + i as u32, *b"bx").unwrap();
    }
    assert_eq!(not_ready(&mut w, Stage::SharedKey), None);
}

#[test]
fn minority_is_not_ready_without_nine_operators_with_sixty_days() {
    let mut w = spread();
    w.reach_pending_shared_key(8);
    w.reach_shared_key();
    w.days(30);
    // Four seated and four on the bench are eight.
    assert_eq!(not_ready(&mut w, Stage::Minority), Some(Unready::Operators));
    w.register(8).unwrap();
    w.days(59);
    assert_eq!(not_ready(&mut w, Stage::Minority), Some(Unready::Operators));
    w.days(1);
    assert_eq!(not_ready(&mut w, Stage::Minority), None);
}

#[test]
fn open_is_not_ready_without_ten_more_on_the_bench() {
    let mut w = minority();
    w.days(30);
    // Remove seven of the 45 outsiders from the bench: 38 are left, one short of 29 and ten.
    for i in 38..45 {
        w.slash(outsider(i)).unwrap();
    }
    assert_eq!(not_ready(&mut w, Stage::Open), Some(Unready::Bench));
    w.register(45).unwrap();
    assert_eq!(not_ready(&mut w, Stage::Open), None);
}

#[test]
fn open_is_not_ready_without_twenty_nine_operators_with_ninety_days() {
    let mut w = minority();
    w.days(29);
    assert_eq!(not_ready(&mut w, Stage::Open), Some(Unready::Operators));
    w.days(1);
    assert_eq!(not_ready(&mut w, Stage::Open), None);
}

// -------------------------------------------------------------------- the lot

#[test]
fn the_lot_draws_the_two_lowest_tickets_and_anyone_can_recompute_it() {
    let mut w = open();
    assert_eq!(w.ctx.day, 90);
    assert!(w.drawn().is_empty());
    w.days(6 - w.ctx.day % 7);
    let day = w.ctx.day + 1;
    let week = day / 7;
    let seed = beacon(day);
    let events = w.next_day(Some(seed));

    // Recomputed from public inputs: the bench, the seed and the week.
    let bench: Vec<OperatorId> = (19..OUTSIDERS).map(outsider).collect();
    let mut tickets: Vec<([u8; 32], OperatorId)> = bench
        .iter()
        .map(|id| {
            let ticket = Sha256::hash(&[b"draupnir/lot", &seed, &week.to_be_bytes(), id]);
            (ticket.0, *id)
        })
        .collect();
    tickets.sort();
    let winners = vec![tickets[0].1, tickets[1].1];
    assert_eq!(
        events.last(),
        Some(&Event::LotDrawn {
            week,
            left: vec![],
            drawn: winners.clone(),
            tickets: 26
        })
    );
    // The winners are promised the first drawn places; the rest of the bench keeps its tickets.
    assert_eq!(w.reg.pending.join[&21], winners[0]);
    assert_eq!(w.reg.pending.join[&22], winners[1]);
    assert_eq!(w.reg.lot_tickets(seed, week), tickets[2..].to_vec());
    assert!(
        w.drawn().is_empty(),
        "the lot's result waits for a ceremony"
    );

    // The lot is a change of set: a reshare among 23.
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Reshare, Reason::SetChange));
    assert_eq!(plan.set.len(), 23);
    let events = w.ceremony();
    for (place, winner) in [(21u8, winners[0]), (22, winners[1])] {
        assert_eq!(
            w.op(&winner).status,
            Status::Seated {
                place,
                drawn_until_week: Some(week + 5)
            }
        );
        let holder = Holder::Outsider(w.op(&winner).account);
        assert!(events.contains(&Event::PlaceSet { place, holder }));
    }
}

#[test]
fn no_seed_on_a_week_boundary_means_no_lot_that_week() {
    let mut w = open();
    w.days(6 - w.ctx.day % 7);
    let events = w.next_day(None);
    assert_eq!(events.last(), Some(&Event::LotSkipped { week: 13 }));
    assert_eq!(w.reg.pending, Pending::default());
    assert_eq!(w.reg.plan(w.ctx), None);
}

#[test]
fn there_is_no_lot_below_the_open_stage_or_within_a_week() {
    let mut w = minority();
    let events = w.run_to_week_boundary();
    assert_eq!(events, vec![Event::DayClosed { day: w.ctx.day }]);
    assert_eq!(w.reg.pending, Pending::default());

    let mut w = open();
    w.run_to_week_boundary();
    let seed = beacon(w.ctx.day + 1);
    let events = w.next_day(Some(seed));
    assert_eq!(events, vec![Event::DayClosed { day: w.ctx.day }]);
}

#[test]
fn drawn_terms_last_five_weeks_and_two_end_each_week() {
    let mut w = open();
    let mut cohorts = Vec::new();
    for filled in [2, 4, 6, 8, 10] {
        let events = w.week();
        let Some(Event::LotDrawn { left, drawn, .. }) = events.last() else {
            panic!("no lot");
        };
        assert!(left.is_empty());
        assert_eq!(drawn.len(), 2);
        cohorts.push(drawn.clone());
        assert_eq!(w.drawn().len(), filled);
        // The drawn places never exceed f of the set.
        let n = w.reg.seated().len();
        assert!(w.drawn().len() <= (n - 1) / 3);
    }
    assert_eq!(w.reg.seated().len(), 31);
    assert_eq!(w.reg.quorum(), 21);

    // In the sixth week the first two end their term and two others are drawn.
    let events = w.run_to_week_boundary();
    let Some(Event::LotDrawn { left, drawn, .. }) = events.last() else {
        panic!("no lot");
    };
    let mut first = cohorts[0].clone();
    first.sort();
    let mut gone = left.clone();
    gone.sort();
    assert_eq!(gone, first);
    assert_eq!(drawn.len(), 2);
    assert!(drawn.iter().all(|id| !first.contains(id)));
    assert_eq!(
        w.drawn().len(),
        10,
        "they hold their places until the ceremony"
    );
    let drawn = drawn.clone();
    w.ceremony();
    assert_eq!(w.drawn().len(), 10);
    for id in &first {
        assert_eq!(w.op(id).status, Status::Bench, "back on the bench");
    }
    for id in &drawn {
        assert!(w.drawn().contains(id));
    }
    assert!(removed(&w).is_empty());
}

#[test]
fn the_lot_skips_a_ticket_that_would_put_three_drawn_places_on_one_host() {
    let mut w = open();
    w.days(6 - w.ctx.day % 7);
    let day = w.ctx.day + 1;
    let tickets = w.reg.lot_tickets(beacon(day), day / 7);
    // The three lowest tickets declare one host.
    for (_, id) in &tickets[..3] {
        let country = w.op(id).country;
        w.update(*id, 900, country).unwrap();
    }
    w.next_day(Some(beacon(day)));
    w.ceremony();
    assert_eq!(w.drawn(), vec![tickets[0].1, tickets[1].1]);

    // Next week the lowest ticket is again on that host: it is passed over.
    w.days(6);
    let day = w.ctx.day + 1;
    let tickets = w.reg.lot_tickets(beacon(day), day / 7);
    let country = w.op(&tickets[0].1).country;
    w.update(tickets[0].1, 900, country).unwrap();
    let events = w.next_day(Some(beacon(day)));
    assert_eq!(
        events.last(),
        Some(&Event::LotDrawn {
            week: day / 7,
            left: vec![],
            drawn: vec![tickets[1].1, tickets[2].1],
            tickets: tickets.len() as u32
        })
    );
}

#[test]
fn the_lot_skips_a_ticket_whose_cluster_already_holds_two_drawn_places() {
    for third_is_near in [true, false] {
        let mut w = open();
        w.week();
        let seated = w.drawn();
        w.days(6);
        let day = w.ctx.day + 1;
        let tickets = w.reg.lot_tickets(beacon(day), day / 7);
        let candidate = tickets[0].1;
        // Every validator measures the candidate and one drawn operator at the same distance;
        // the other drawn operator too, or not.
        w.rtt.insert(candidate, 50);
        w.rtt.insert(seated[0], 51);
        w.rtt.insert(seated[1], if third_is_near { 49 } else { 60 });
        let events = w.next_day(Some(beacon(day)));
        let Some(Event::LotDrawn { drawn, .. }) = events.last() else {
            panic!("no lot");
        };
        if third_is_near {
            // The three are one cluster, which may hold two drawn places.
            assert_eq!(drawn, &vec![tickets[1].1, tickets[2].1]);
        } else {
            assert_eq!(drawn, &vec![tickets[0].1, tickets[1].1]);
        }
    }
}

#[test]
fn a_cluster_needs_a_quorum_of_validators_that_measured_both() {
    // The same measurements from fewer than a quorum of the seated operators place nobody
    // together.
    let mut w = open();
    w.week();
    let seated = w.drawn();
    w.days(6);
    let day = w.ctx.day + 1;
    let tickets = w.reg.lot_tickets(beacon(day), day / 7);
    let candidate = tickets[0].1;
    let near: Vec<OperatorId> = [candidate, seated[0], seated[1]].to_vec();
    let quorum = w.reg.quorum() as usize;
    // The day's reports, made by hand: all but `quorum - 3` of the seated operators see the
    // three at different distances.
    let few: Vec<OperatorId> = w.reg.places[..quorum - 3]
        .iter()
        .flatten()
        .copied()
        .collect();
    let targets: Vec<OperatorId> = w
        .reg
        .operators
        .iter()
        .filter(|(_, op)| !matches!(op.status, Status::Removed(_)))
        .map(|(id, _)| *id)
        .collect();
    for reporter in w.voters() {
        for (i, target) in targets.iter().enumerate() {
            if reporter == *target {
                continue;
            }
            let rtt = match near.iter().position(|n| n == target) {
                Some(_) if few.contains(&reporter) => 50,
                Some(at) => 50 + 10 * at as u32,
                None => 10 + 5 * i as u32,
            };
            w.probe(reporter, *target, 10_000, rtt).unwrap();
        }
    }
    w.ctx.day += 1;
    w.ctx.height += 100;
    let events = w
        .apply(Input::CloseDay {
            beacon: Some(beacon(day)),
        })
        .unwrap();
    let Some(Event::LotDrawn { drawn, .. }) = events.last() else {
        panic!("no lot");
    };
    assert_eq!(drawn[0], candidate);
}

#[test]
fn a_lost_tenured_place_ends_a_drawn_term_early_so_the_drawn_stay_within_f() {
    let mut w = open_full();
    assert_eq!((w.reg.seated().len(), w.drawn().len()), (31, 10));
    let earliest = w
        .drawn()
        .into_iter()
        .min_by_key(|id| match w.op(id).status {
            Status::Seated {
                drawn_until_week: Some(week),
                place,
            } => (week, std::cmp::Reverse(place)),
            _ => unreachable!(),
        });
    w.slash(w.p(10)).unwrap();
    // Thirty places tolerate nine faults, so ten drawn places would be one too many.
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Rekey, Reason::Slash));
    assert_eq!(plan.set.len(), 29);
    w.ceremony();
    assert_eq!((w.reg.seated().len(), w.drawn().len()), (29, 9));
    assert_eq!(w.op(&earliest.unwrap()).status, Status::Bench);
    assert_eq!(removed(&w).len(), 1);
}

// --------------------------------------------------------------------- tenure

#[test]
fn promotion_to_tenure_is_never_automatic() {
    let mut w = open_full();
    let vacated = w.p(10);
    w.slash(vacated).unwrap();
    w.ceremony();
    assert_eq!(w.reg.places[10], None);

    // Weeks pass, the lot runs, ceremonies complete: the tenured place stays empty and no drawn
    // operator holds a tenured place.
    for _ in 0..3 {
        w.week();
        assert_eq!(w.reg.places[10], None);
        for id in w.drawn() {
            assert!(matches!(
                w.op(&id).status,
                Status::Seated {
                    place: 21..,
                    drawn_until_week: Some(_)
                }
            ));
        }
    }

    // Only the seated set's vote fills it.
    let chosen = *w.drawn().last().unwrap();
    let motion = Motion::Tenure {
        operator: chosen,
        place: 10,
    };
    w.pass(motion).unwrap();
    assert_eq!(w.reg.places[10], None, "and only at a ceremony");
    assert_eq!(w.reg.pending.join[&10], chosen);
    w.week();
    assert_eq!(w.reg.places[10], Some(chosen));
    assert_eq!(
        w.op(&chosen).status,
        Status::Seated {
            place: 10,
            drawn_until_week: None
        }
    );
    assert!(!w.drawn().contains(&chosen));
    // Tenured, it no longer leaves by the lot.
    for _ in 0..6 {
        w.week();
        assert_eq!(w.reg.places[10], Some(chosen));
    }
}

#[test]
fn tenure_refuses_an_operator_that_holds_no_drawn_place() {
    let mut w = open_full();
    w.slash(w.p(10)).unwrap();
    w.ceremony();
    let tenured = w.p(5);
    let bench: OperatorId = w.reg.lot_tickets([0; 32], w.ctx.day / 7)[0].1;
    for operator in [tenured, bench] {
        let motion = Motion::Tenure {
            operator,
            place: 10,
        };
        assert_eq!(w.vote(w.p(0), motion), Err(Refusal::NotDrawn));
    }
    // A drawn operator, but into a place that is held, or drawn, or not there.
    let drawn = w.drawn()[0];
    let at = |place| Motion::Tenure {
        operator: drawn,
        place,
    };
    assert_eq!(w.vote(w.p(0), at(5)), Err(Refusal::PlaceTaken));
    assert_eq!(w.vote(w.p(0), at(25)), Err(Refusal::NotTenuredPlace));
    assert_eq!(w.vote(w.p(0), at(31)), Err(Refusal::NoSuchPlace));
    assert!(w.vote(w.p(0), at(10)).is_ok());
}

// -------------------------------------------------------------------- removal

#[test]
fn a_slashing_removes_by_rule_and_forces_a_rekey() {
    let mut w = shared_key();
    let bad = outsider(0);
    let key = w.reg.term().key.clone();
    assert_eq!(
        w.slash(bad),
        Ok(vec![Event::Removed {
            operator: bad,
            removal: Removal::Slashed
        }])
    );
    assert_eq!(w.op(&bad).status, Status::Removed(Removal::Slashed));
    // It holds a share until the ceremony, so it is still in the set that signs.
    assert!(w.reg.seated().contains(&bad));
    assert_eq!(w.reg.places[6], Some(bad));
    assert!(w.reg.pending.leave.contains(&bad));
    assert!(w.reg.pending.rekey_forced);
    // It can no longer act.
    assert_eq!(
        w.vote(
            bad,
            Motion::Advance {
                to: Stage::Minority
            }
        ),
        Err(Refusal::RemovedOperator)
    );
    assert_eq!(w.probe(bad, w.p(0), 1, 1), Err(Refusal::RemovedOperator));
    assert_eq!(w.update(bad, 1, *b"aa"), Err(Refusal::RemovedOperator));

    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Rekey, Reason::Slash));
    assert_eq!(plan.set.len(), 9);
    assert!(!plan.set.contains(&bad));
    let events = w.ceremony();
    assert!(events.contains(&Event::PlaceSet {
        place: 6,
        holder: Holder::Empty
    }));
    assert_eq!(w.reg.places[6], None);
    assert!(!w.reg.seated().contains(&bad));
    assert_ne!(w.reg.term().key, key, "a slashing asks for a new key");
    assert_eq!(w.reg.pending, Pending::default());
    assert_eq!(w.reg.plan(w.ctx), None);
    assert_eq!(w.op(&bad).status, Status::Removed(Removal::Slashed));
}

#[test]
fn slash_refuses_an_unknown_or_already_removed_operator() {
    let mut w = shared_key();
    assert_eq!(w.slash(outsider(55)), Err(Refusal::UnknownOperator));
    w.slash(outsider(0)).unwrap();
    assert_eq!(w.slash(outsider(0)), Err(Refusal::RemovedOperator));
}

#[test]
fn slashing_a_bench_operator_needs_no_ceremony() {
    let mut w = shared_key();
    w.slash(outsider(20)).unwrap();
    assert_eq!(
        w.op(&outsider(20)).status,
        Status::Removed(Removal::Slashed)
    );
    assert!(!w.reg.pending.rekey_forced);
    assert_eq!(w.reg.plan(w.ctx), None);
}

#[test]
fn a_slashing_drops_the_operators_promise_votes_and_motions() {
    let mut w = pending_shared_key();
    w.admit(0..1, &[7]);
    let about = Motion::Admit {
        operator: outsider(1),
        place: 8,
    };
    let other = Motion::Admit {
        operator: outsider(2),
        place: 9,
    };
    let voter = w.p(1);
    w.vote(voter, about).unwrap();
    w.vote(voter, other).unwrap();
    w.slash(outsider(0)).unwrap();
    assert!(w.reg.pending.join.is_empty(), "a promised place is lost");
    w.slash(outsider(1)).unwrap();
    assert!(!w.reg.motions.contains_key(&about));
    w.slash(voter).unwrap();
    assert!(w.reg.motions[&other].votes.is_empty());
}

#[test]
fn missed_leader_turns_cut_pay_and_never_remove_a_place() {
    let mut w = shared_key();
    let before = w.reg.seated();
    for _ in 0..1_000 {
        assert_eq!(
            w.apply(Input::LeaderTurn {
                place: 3,
                taken: false
            }),
            Ok(vec![])
        );
    }
    let holder = w.p(3);
    assert_eq!(w.op(&holder).leader_turns, 1_000);
    assert_eq!(w.op(&holder).leader_missed, 1_000);
    assert_eq!(w.reg.duty_bps(3), 0, "no turn taken, no duty pay");
    // But the place is its own: no removal, no pending change, no ceremony.
    assert_eq!(
        w.op(&holder).status,
        Status::Seated {
            place: 3,
            drawn_until_week: None
        }
    );
    assert_eq!(w.reg.seated(), before);
    assert_eq!(w.reg.pending, Pending::default());
    assert_eq!(w.reg.plan(w.ctx), None);
    assert!(removed(&w).is_empty());
    w.days(30);
    assert_eq!(w.reg.seated(), before);
}

#[test]
fn duty_scales_with_turns_taken_and_the_gateway_figure() {
    let mut w = shared_key();
    assert_eq!(w.reg.duty_bps(4), 10_000, "no turn yet counts as all taken");
    for taken in [true, false, true, true] {
        w.apply(Input::LeaderTurn { place: 4, taken }).unwrap();
    }
    assert_eq!(w.reg.duty_bps(4), 7_500);
    assert_eq!(
        w.apply(Input::Gateway {
            place: 4,
            bps: 8_000
        }),
        Ok(vec![])
    );
    assert_eq!(w.reg.duty_bps(4), 6_000);
    assert_eq!(w.reg.duty_bps(5), 10_000);
    assert_eq!(w.reg.duty_bps(200), 0);
    assert_eq!(
        w.apply(Input::Gateway {
            place: 4,
            bps: 10_001
        }),
        Err(Refusal::BadFigure)
    );
}

#[test]
fn a_turn_or_a_gateway_figure_needs_a_held_place() {
    let mut w = shared_key();
    w.slash(outsider(0)).unwrap();
    w.ceremony();
    for input in [
        Input::LeaderTurn {
            place: 6,
            taken: true,
        },
        Input::Gateway {
            place: 6,
            bps: 5_000,
        },
    ] {
        assert_eq!(w.apply(input), Err(Refusal::VacantPlace));
    }
    assert_eq!(w.reg.duty_bps(6), 0);
    assert_eq!(
        w.apply(Input::LeaderTurn {
            place: 10,
            taken: true
        }),
        Err(Refusal::NoSuchPlace)
    );
}

/// At Minority, with a ceremony due: one operator slashed.
fn minority_ceremony_due(slashed: u64) -> World {
    let mut w = minority();
    w.slash(outsider(slashed)).unwrap();
    w
}

#[test]
fn a_share_revealed_by_f_plus_one_dealers_in_two_ceremonies_removes_its_player() {
    let mut w = minority_ceremony_due(0);
    let player = outsider(5);
    // A rekey among twelve is dealt by twelve: f is three, so four dealers count.
    let mut outcome = w.outcome();
    assert_eq!(outcome.new_set.len(), 12);
    outcome.reveals = vec![(player, 4)];
    let events = w.run(outcome).unwrap();
    assert!(matches!(events.last(), Some(Event::TermBegan { .. })));
    assert_eq!(w.op(&player).reveal_ceremonies, 1);
    assert!(removed(&w).len() == 1, "once counts, and removes nobody");
    assert_eq!(w.reg.plan(w.ctx), None);

    // A second ceremony, a second reveal by four dealers.
    w.slash(outsider(1)).unwrap();
    let mut outcome = w.outcome();
    outcome.reveals = vec![(player, 4)];
    let events = w.run(outcome).unwrap();
    assert_eq!(
        events.last(),
        Some(&Event::Removed {
            operator: player,
            removal: Removal::Revealed
        })
    );
    assert_eq!(w.op(&player).status, Status::Removed(Removal::Revealed));
    // It leaves at the next ceremony, which is a reshare: no new key is owed for it.
    assert!(w.reg.seated().contains(&player));
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Reshare, Reason::SetChange));
    w.ceremony();
    assert!(!w.reg.seated().contains(&player));
    assert_eq!(w.reg.seated().len(), 10);
}

#[test]
fn a_reveal_by_f_dealers_or_fewer_counts_against_nobody() {
    let mut w = minority_ceremony_due(0);
    let player = outsider(5);
    for slashed in [1, 2, 3] {
        let mut outcome = w.outcome();
        // f of the dealers is three: one dealer can reveal a dealing the player did acknowledge.
        outcome.reveals = vec![(player, 3)];
        w.run(outcome).unwrap();
        assert_eq!(w.op(&player).reveal_ceremonies, 0);
        w.slash(outsider(slashed)).unwrap();
    }
    assert_eq!(
        w.op(&player).status,
        Status::Seated {
            place: 5,
            drawn_until_week: None
        }
    );
}

#[test]
fn a_reshare_counts_reveals_against_the_old_sets_dealers() {
    // A reshare is dealt by the old set. Thirteen dealers tolerate four faults, so four
    // dealers' reveals count against nobody and five do.
    let mut w = minority();
    let player = outsider(5);
    w.reg
        .operators
        .get_mut(&outsider(6))
        .unwrap()
        .reveal_ceremonies = 2;
    w.reg.operators.get_mut(&outsider(6)).unwrap().status = Status::Removed(Removal::Revealed);
    w.reg.pending.leave.insert(outsider(6));
    let mut outcome = w.outcome();
    assert_eq!(outcome.kind, Kind::Reshare);
    outcome.reveals = vec![(player, 4), (outsider(7), 5)];
    w.run(outcome).unwrap();
    assert_eq!(w.op(&player).reveal_ceremonies, 0);
    assert_eq!(w.op(&outsider(7)).reveal_ceremonies, 1);
}

// ----------------------------------------------------------------- ceremonies

#[test]
fn ceremony_refuses_a_wrong_round() {
    let mut w = minority_ceremony_due(0);
    let mut outcome = w.outcome();
    outcome.round += 1;
    assert_eq!(w.run(outcome), Err(Refusal::WrongRound));
    assert_eq!(w.reg.ceremony_round, w.outcome().round);
}

#[test]
fn ceremony_refuses_when_none_is_due() {
    let mut w = minority();
    assert_eq!(w.reg.plan(w.ctx), None);
    for kind in [Kind::Rekey, Kind::Reshare] {
        let outcome = Outcome {
            round: w.reg.ceremony_round,
            kind,
            ok: true,
            new_set: w.reg.seated(),
            new_key: b"another".to_vec(),
            takeover_height: w.ctx.height,
            reveals: vec![],
        };
        assert_eq!(w.run(outcome), Err(Refusal::NotDue));
    }
}

#[test]
fn ceremony_refuses_the_wrong_kind() {
    // A slashing asks for a rekey; a reshare will not do.
    let mut w = minority_ceremony_due(0);
    let mut outcome = w.outcome();
    outcome.kind = Kind::Reshare;
    outcome.new_key = w.reg.term().key.clone();
    assert_eq!(w.run(outcome), Err(Refusal::WrongKind));
    // And a set change asks for a reshare; nobody may slip in a new key.
    let mut w = reshare_due();
    let mut outcome = w.outcome();
    outcome.kind = Kind::Rekey;
    outcome.new_key = b"another".to_vec();
    assert_eq!(w.run(outcome), Err(Refusal::WrongKind));
}

#[test]
fn ceremony_refuses_a_set_other_than_the_planned_one() {
    let mut w = minority_ceremony_due(0);
    let planned = w.outcome();
    let mut fewer = planned.clone();
    fewer.new_set.pop();
    assert_eq!(w.run(fewer), Err(Refusal::WrongSet));
    let mut with_slashed = planned.clone();
    with_slashed.new_set = w.reg.seated();
    assert_eq!(w.run(with_slashed), Err(Refusal::WrongSet));
    let mut unsorted = planned;
    unsorted.new_set.reverse();
    assert_eq!(w.run(unsorted), Err(Refusal::WrongSet));
}

#[test]
fn a_reshare_must_come_back_with_the_same_key() {
    let mut w = reshare_due();
    let mut outcome = w.outcome();
    outcome.new_key = b"another".to_vec();
    assert_eq!(w.run(outcome), Err(Refusal::KeyChanged));
}

#[test]
fn a_rekey_must_come_back_with_a_different_key() {
    let mut w = minority_ceremony_due(0);
    let mut outcome = w.outcome();
    outcome.new_key = w.reg.term().key.clone();
    assert_eq!(w.run(outcome), Err(Refusal::KeyUnchanged));
}

#[test]
fn ceremony_refuses_a_takeover_height_behind_the_chain_or_the_term() {
    let mut w = minority_ceremony_due(0);
    let mut behind = w.outcome();
    behind.takeover_height = w.ctx.height - 1;
    assert_eq!(w.run(behind), Err(Refusal::BadTakeover));
    let mut never = w.outcome();
    never.takeover_height = u64::MAX;
    assert_eq!(w.run(never), Err(Refusal::BadTakeover));

    // The first handoff cannot take over at height 0: term 0 signs that block.
    let mut w = World::genesis(false);
    w.ctx.height = 0;
    w.slash(w.p(0)).unwrap();
    let outcome = w.outcome();
    assert_eq!(outcome.takeover_height, 0);
    assert_eq!(w.run(outcome), Err(Refusal::BadTakeover));
}

#[test]
fn ceremony_refuses_reveals_that_name_a_player_twice_or_nobody_known() {
    let mut w = minority_ceremony_due(0);
    let mut twice = w.outcome();
    twice.reveals = vec![(outsider(5), 1), (outsider(5), 4)];
    assert_eq!(w.run(twice), Err(Refusal::BadReveals));
    let mut unknown = w.outcome();
    unknown.reveals = vec![(outsider(55), 4)];
    assert_eq!(w.run(unknown), Err(Refusal::UnknownOperator));
}

#[test]
fn a_failed_ceremony_keeps_the_key_and_the_set_and_spends_the_round() {
    let mut w = minority_ceremony_due(0);
    let before = w.reg.clone();
    let mut outcome = w.outcome();
    outcome.ok = false;
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyFailed { round }]));
    let mut expected = before;
    expected.ceremony_round += 1;
    assert_eq!(w.reg, expected);
    // The ceremony is still due, under the next round.
    assert_eq!(w.reg.plan(w.ctx).unwrap().round, round + 1);
    w.ceremony();
    assert_eq!(w.reg.seated().len(), 12);
}

#[test]
fn below_minority_a_ceremony_with_any_published_share_does_not_count() {
    // GDD 10.4: at Shared key the project holds six of ten shares, and one published share of an
    // outsider would give it a quorum alone.
    let mut w = pending_shared_key();
    w.admit(0..4, &[6, 7, 8, 9]);
    let before = w.reg.clone();
    let mut outcome = w.outcome();
    outcome.reveals = vec![(outsider(2), 1)];
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyVoid { round }]));
    let mut expected = before;
    expected.ceremony_round += 1;
    expected.void_ceremonies.insert(outsider(2), 1);
    assert_eq!(w.reg, expected, "the old key, set and stage stand");
    assert_eq!(w.reg.stage, Stage::Spread);

    // A reveal entry with no dealer behind it is not a published share.
    let mut outcome = w.outcome();
    outcome.reveals = vec![(outsider(2), 0)];
    assert!(w.run(outcome).is_ok());
    assert_eq!(w.reg.stage, Stage::SharedKey);

    // The same rule holds inside the Shared key stage.
    w.slash(outsider(0)).unwrap();
    let mut outcome = w.outcome();
    outcome.reveals = vec![(w.p(0), 1)];
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyVoid { round }]));
}

#[test]
fn from_minority_a_ceremony_counts_with_at_most_f_published_shares() {
    // Into Minority: thirteen players tolerate four published shares.
    let mut w = shared_key();
    w.days(30);
    w.pass(Motion::Advance {
        to: Stage::Minority,
    })
    .unwrap();
    w.admit(4..9, &[4, 5, 10, 11, 12]);
    let reveals = |n: u64| (0..n).map(|i| (outsider(i), 1)).collect::<Vec<_>>();
    let mut outcome = w.outcome();
    outcome.reveals = reveals(5);
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyVoid { round }]));
    assert_eq!(w.reg.stage, Stage::SharedKey);
    let mut outcome = w.outcome();
    outcome.reveals = reveals(4);
    assert!(w.run(outcome).is_ok());
    assert_eq!(w.reg.stage, Stage::Minority);

    // Inside Minority, a rekey among twelve tolerates three.
    w.slash(outsider(0)).unwrap();
    let mut outcome = w.outcome();
    outcome.reveals = (1..5).map(|i| (outsider(i), 1)).collect();
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyVoid { round }]));
    let mut outcome = w.outcome();
    outcome.reveals = (1..4).map(|i| (outsider(i), 1)).collect();
    assert!(w.run(outcome).is_ok());
}

#[test]
fn a_clean_rehearsal_is_counted_and_changes_nothing_else() {
    let mut w = spread();
    let before = w.reg.clone();
    assert_eq!(
        w.rehearse(true, vec![]),
        vec![Event::RehearsalDone {
            round: before.ceremony_round,
            clean: true
        }]
    );
    let mut expected = before;
    expected.ceremony_round += 1;
    expected.clean_rehearsals += 1;
    assert_eq!(w.reg, expected);

    // A rehearsal that failed or published a share spends its round and counts for nothing.
    let round = w.reg.ceremony_round;
    assert_eq!(
        w.rehearse(false, vec![]),
        vec![Event::RehearsalDone {
            round,
            clean: false
        }]
    );
    w.rehearse(true, vec![(w.p(0), 1)]);
    expected.ceremony_round += 2;
    assert_eq!(w.reg, expected);
    // A rehearsal's reveals count against nobody.
    w.rehearse(true, vec![(w.p(0), 7)]);
    w.rehearse(true, vec![(w.p(0), 7)]);
    assert_eq!(w.op(&w.p(0)).reveal_ceremonies, 0);
    assert!(removed(&w).is_empty());
}

#[test]
fn the_open_stage_rekeys_every_twenty_six_weeks_and_no_other_stage_does() {
    let w = open();
    let last = w.reg.last_rekey_week;
    assert_eq!(last, 90 / 7);
    let at = |day: u64| {
        w.reg.plan(Ctx {
            height: w.ctx.height,
            day,
        })
    };
    assert_eq!(at(w.ctx.day), None);
    assert_eq!(at((last + 26) * 7 - 1), None);
    let plan = at((last + 26) * 7).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Rekey, Reason::Scheduled));
    assert_eq!(plan.set, w.reg.seated());

    // The rekey resets the clock.
    let mut w = w.clone();
    w.ctx.day = (last + 26) * 7;
    let key = w.reg.term().key.clone();
    w.ceremony();
    assert_ne!(w.reg.term().key, key);
    assert_eq!(w.reg.last_rekey_week, last + 26);
    assert_eq!(w.reg.plan(w.ctx), None);

    // Below Open nothing is scheduled, however long the term.
    for w in [spread(), shared_key(), minority()] {
        for day in [w.ctx.day, 26 * 7, 1_000 * 7, u64::MAX] {
            assert_eq!(
                w.reg.plan(Ctx {
                    height: w.ctx.height,
                    day
                }),
                None
            );
        }
    }
}

#[test]
fn a_slashing_while_a_stage_waits_rekeys_without_beginning_the_stage() {
    let mut w = pending_shared_key();
    w.admit(0..2, &[7, 8]);
    assert_eq!(w.reg.plan(w.ctx), None, "the stage waits for its places");
    let bad = w.p(0);
    let gives_up = w.p(6);
    w.slash(bad).unwrap();

    // The rekey takes the slashed operator out and nothing else: the project's give-up and the
    // admissions wait for the stage.
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!((plan.kind, plan.reason), (Kind::Rekey, Reason::Slash));
    assert_eq!(plan.set.len(), 6);
    assert!(plan.set.contains(&gives_up));
    let events = w.ceremony();
    assert_eq!(
        events[0],
        Event::PlaceSet {
            place: 0,
            holder: Holder::Empty
        }
    );
    assert_eq!(w.reg.stage, Stage::Spread);
    assert_eq!(w.reg.pending.stage, Some(Stage::SharedKey));
    assert_eq!(w.reg.pending.join.len(), 2);
    assert_eq!(w.reg.pending.leave, BTreeSet::from([gives_up]));
    assert_eq!(w.reg.places.len(), 7);
    assert_eq!(w.reg.plan(w.ctx), None);

    // The stage begins once its ten places are promised: five to the project, five to
    // outsiders.
    w.admit(2..5, &[9, 6, 0]);
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!(
        (plan.kind, plan.reason),
        (Kind::Rekey, Reason::StageAdvance)
    );
    assert_eq!(plan.set.len(), 10);
    w.ceremony();
    assert_eq!(w.reg.stage, Stage::SharedKey);
    let project = w
        .reg
        .places
        .iter()
        .filter(|id| w.op(&id.unwrap()).project)
        .count();
    assert_eq!(project, 5);
}

#[test]
fn the_smallest_groups_that_could_halt_or_sign_are_counted() {
    let w = spread();
    // Seven places on hosts 2, 2, 2, 1 and in countries 4, 3. Halting takes three places,
    // signing five.
    assert_eq!(w.reg.smallest_halting_group(), (2, 1));
    assert_eq!(w.reg.smallest_signing_group(), (3, 2));
}

#[test]
fn term_at_follows_the_start_heights() {
    let w = spread();
    let start = w.reg.term().start_height;
    assert_eq!(w.reg.term_at(0).number, 0);
    assert_eq!(w.reg.term_at(start - 1).number, 0);
    assert_eq!(w.reg.term_at(start).number, 1);
    assert_eq!(w.reg.term_at(u64::MAX).number, 1);
}

// ------------------------------------------------------------------- encoding

#[test]
fn the_state_has_one_byte_form_and_a_root() {
    let mut w = open_full();
    // Put something in every field.
    w.vote(
        w.p(0),
        Motion::Admit {
            operator: outsider(40),
            place: 9,
        },
    )
    .unwrap_err();
    w.slash(w.p(9)).unwrap();
    w.vote(
        w.p(0),
        Motion::Tenure {
            operator: w.drawn()[0],
            place: 9,
        },
    )
    .unwrap();
    w.probe(w.p(0), w.p(1), 9_999, 3).unwrap();
    w.rehearse(true, vec![]);
    let bytes = w.reg.encode();
    let decoded = Registry::decode(&bytes).unwrap();
    assert_eq!(decoded, w.reg);
    assert_eq!(decoded.encode(), bytes);
    assert_eq!(decoded.root(), w.reg.root());
    assert_eq!(w.reg.root(), Sha256::hash(&[&bytes]).0);

    // Shorter or longer bytes are not a state.
    for cut in [0, 1, 31, 32, bytes.len() / 2, bytes.len() - 1] {
        assert_eq!(Registry::decode(&bytes[..cut]), None);
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(Registry::decode(&longer), None);

    // Any change to the state changes the root.
    let root = w.reg.root();
    w.probe(w.p(0), w.p(2), 9_999, 3).unwrap();
    assert_ne!(w.reg.root(), root);
}

// ------------------------------------------------------------------- handoffs

/// With real keys: at Home, the rekey into Spread done and its handoff not yet given.
fn spread_awaiting_handoff() -> (World, crate::Handoff) {
    let mut w = World::genesis(true);
    w.spread_out();
    w.pass(Motion::Advance { to: Stage::Spread }).unwrap();
    let old = w.deals[0].clone();
    let new = deal(1001, 7);
    let mut outcome = w.outcome();
    outcome.new_key = group_key(&new);
    let takeover = outcome.takeover_height;
    w.run(outcome).unwrap();
    let signers: Vec<_> = w.reg.term().set.iter().map(secret).collect();
    let handoff = build(&CHAIN, 1, takeover, &old, group_key(&new), &signers);
    w.deals.push(new);
    (w, handoff)
}

#[test]
fn a_handoff_is_stored_once_on_the_latest_term() {
    let (mut w, handoff) = spread_awaiting_handoff();
    assert_eq!(
        w.apply(Input::Handoff(handoff.clone())),
        Ok(vec![Event::HandoffStored { term: 1 }])
    );
    assert_eq!(w.reg.term().handoff, Some(handoff.clone()));
    assert_eq!(w.apply(Input::Handoff(handoff)), Err(Refusal::NoHandoffDue));
}

#[test]
fn handoff_refuses_when_no_term_waits_for_one() {
    let (_, handoff) = spread_awaiting_handoff();
    // The first term is reached by no handoff.
    let mut w = World::genesis(true);
    assert_eq!(w.apply(Input::Handoff(handoff)), Err(Refusal::NoHandoffDue));
}

#[test]
fn handoff_refuses_one_that_does_not_name_the_latest_term() {
    let (mut w, handoff) = spread_awaiting_handoff();
    let changes: [fn(&mut crate::Handoff); 4] = [
        |h| h.term = 2,
        |h| h.takeover_height += 1,
        |h| h.new_key = group_key(&deal(77, 7)),
        |h| {
            h.new_set.pop();
        },
    ];
    for change in changes {
        let mut other = handoff.clone();
        change(&mut other);
        assert_eq!(
            w.apply(Input::Handoff(other)),
            Err(Refusal::HandoffMismatch)
        );
    }
    assert_eq!(w.reg.term().handoff, None);
}

#[test]
fn handoff_refuses_signatures_that_do_not_hold() {
    let (mut w, handoff) = spread_awaiting_handoff();
    // Signed by a key that is not the first term's.
    let signers: Vec<_> = w.reg.term().set.iter().map(secret).collect();
    let forged = build(
        &CHAIN,
        1,
        handoff.takeover_height,
        &deal(77, 7),
        handoff.new_key.clone(),
        &signers,
    );
    assert_eq!(
        w.apply(Input::Handoff(forged)),
        Err(Refusal::Handoff(HandoffError::BadThresholdSignature))
    );
    // Signed by too few of the new set.
    let mut thin = handoff.clone();
    thin.identity_signatures.truncate(4);
    assert_eq!(
        w.apply(Input::Handoff(thin)),
        Err(Refusal::Handoff(HandoffError::TooFewIdentities {
            need: 5,
            got: 4
        }))
    );
    assert_eq!(w.reg.term().handoff, None);
    assert!(w.apply(Input::Handoff(handoff)).is_ok());
}

// ---------------------------------------------------------------- rehearsals

#[test]
fn rehearsal_home_to_spread_with_real_keys() {
    // Genesis at Home: seven project operators on one host, one key.
    let mut w = World::genesis(true);
    let seven = w.reg.seated();
    let genesis_key = w.reg.term().key.clone();
    let mut client = KeyChain::new(CHAIN, genesis_key.clone(), seven.clone());
    assert_eq!(w.reg.stage, Stage::Home);
    assert_eq!(w.reg.plan(w.ctx), None);

    // The seven move onto four providers in two countries, at most two on one.
    assert_eq!(
        w.vote(w.p(0), Motion::Advance { to: Stage::Spread }),
        Err(Refusal::NotReady(Unready::Hosts))
    );
    w.spread_out();
    assert_eq!(w.reg.plan(w.ctx), None, "moving hosts is no cause");

    // They vote to advance.
    w.pass(Motion::Advance { to: Stage::Spread }).unwrap();
    assert_eq!(w.reg.stage, Stage::Home);

    // A rekey is due among the same seven.
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!(
        plan,
        Plan {
            round: 0,
            kind: Kind::Rekey,
            set: seven.clone(),
            reason: Reason::StageAdvance
        }
    );

    // The ceremony succeeds with a new key, and the handoff is built as the node would.
    let takeover = w.ctx.height;
    let (events, handoff) = w.ceremony_with_handoff();
    assert_eq!(
        events,
        vec![
            Event::StageBegan {
                stage: Stage::Spread
            },
            Event::TermBegan {
                number: 1,
                start_height: takeover + 1,
                kind: Kind::Rekey
            },
        ],
        "every place is still the project's, so no holder changed"
    );
    assert_eq!(w.reg.stage, Stage::Spread);
    assert_eq!(w.reg.seated(), seven);
    assert_ne!(w.reg.term().key, genesis_key);
    assert_eq!(w.reg.ceremony_round, 1);
    assert_eq!(w.reg.plan(w.ctx), None);

    // The registry accepts the handoff, and a client follows it from genesis.
    assert_eq!(
        w.apply(Input::Handoff(handoff.clone())),
        Ok(vec![Event::HandoffStored { term: 1 }])
    );
    assert_eq!(client.accept(&handoff), Ok(()));
    assert_eq!(client.term(), 1);
    assert_eq!(client.key(), &w.reg.term().key[..]);
    assert_eq!(client.set(), &w.reg.seated()[..]);
    assert_eq!(client.key_at(takeover).unwrap().0, 0);
    assert_eq!(client.key_at(takeover + 1).unwrap().0, 1);
    assert_eq!(w.reg.term_at(takeover).number, 0);
    assert_eq!(w.reg.term_at(takeover + 1).number, 1);
    // The handoff in the registry is the one the client checked.
    let stored = Registry::decode(&w.reg.encode()).unwrap();
    assert_eq!(stored.term().handoff.as_ref(), Some(&handoff));
}

#[test]
fn rehearsal_spread_to_shared_key_with_four_outsiders() {
    // Home to Spread first, with its handoff.
    let mut w = World::genesis(true);
    let mut client = KeyChain::new(CHAIN, w.reg.term().key.clone(), w.reg.seated());
    w.spread_out();
    w.pass(Motion::Advance { to: Stage::Spread }).unwrap();
    let (_, handoff) = w.ceremony_with_handoff();
    w.apply(Input::Handoff(handoff.clone())).unwrap();
    client.accept(&handoff).unwrap();
    let project = w.reg.seated();

    // Four outsiders join the bench. Day by day the seven measure them.
    for i in 0..4 {
        w.register(i).unwrap();
    }
    let advance = Motion::Advance {
        to: Stage::SharedKey,
    };
    w.days(29);
    w.rehearse(true, vec![]);
    w.rehearse(true, vec![]);
    assert_eq!(
        w.vote(w.p(0), advance),
        Err(Refusal::NotReady(Unready::Operators)),
        "29 days are not 30"
    );
    w.days(1);
    for i in 0..4 {
        let op = w.op(&outsider(i));
        assert_eq!(op.availability, vec![10_000; 30]);
        assert_eq!(op.status, Status::Bench);
    }

    // The seven vote to advance. The project gives up its highest-numbered place.
    let gives_up = w.p(6);
    w.pass(advance).unwrap();
    assert_eq!(w.reg.pending.stage, Some(Stage::SharedKey));
    assert_eq!(w.reg.pending.leave, BTreeSet::from([gives_up]));
    assert_eq!(w.reg.plan(w.ctx), None, "four places are not yet filled");

    // They admit the four, each by its own vote.
    for (i, place) in [6u8, 7, 8, 9].into_iter().enumerate() {
        let motion = Motion::Admit {
            operator: outsider(i as u64),
            place,
        };
        w.pass(motion).unwrap();
    }
    assert_eq!(
        w.reg.seated(),
        project,
        "nothing changes before the ceremony"
    );

    // A rekey is due among the ten.
    let plan = w.reg.plan(w.ctx).unwrap();
    assert_eq!(
        (plan.kind, plan.reason),
        (Kind::Rekey, Reason::StageAdvance)
    );
    assert_eq!(plan.set.len(), 10);
    assert!(!plan.set.contains(&gives_up));

    let old_key = w.reg.term().key.clone();
    let (events, handoff) = w.ceremony_with_handoff();
    let mut expected = vec![Event::StageBegan {
        stage: Stage::SharedKey,
    }];
    for (i, place) in [6u8, 7, 8, 9].into_iter().enumerate() {
        expected.push(Event::PlaceSet {
            place,
            holder: Holder::Outsider(account(i as u64)),
        });
    }
    expected.push(Event::TermBegan {
        number: 2,
        start_height: w.reg.term().start_height,
        kind: Kind::Rekey,
    });
    assert_eq!(events, expected);

    // Ten places, six the project's.
    assert_eq!(w.reg.stage, Stage::SharedKey);
    assert_eq!(w.reg.places.len(), 10);
    assert!(w.reg.places.iter().all(Option::is_some));
    let holders: Vec<Holder> = (0..10).map(|place| w.reg.holder(place)).collect();
    assert_eq!(holders.iter().filter(|h| **h == Holder::Project).count(), 6);
    assert_eq!(&holders[..6], &[Holder::Project; 6]);
    assert_eq!(w.op(&gives_up).status, Status::Bench);
    assert_eq!(w.reg.quorum(), 7, "the project's six cannot sign alone");
    assert_ne!(w.reg.term().key, old_key);
    assert_eq!(w.reg.pending, Pending::default());
    assert_eq!(w.reg.plan(w.ctx), None);

    // The handoff: the seven's key signs the ten's key, and seven of the ten sign too.
    assert_eq!(handoff.new_set.len(), 10);
    assert_eq!(handoff.identity_signatures.len(), 7);
    w.apply(Input::Handoff(handoff.clone())).unwrap();
    assert_eq!(client.accept(&handoff), Ok(()));
    assert_eq!(client.term(), 2);
    assert_eq!(client.key(), &w.reg.term().key[..]);
    assert_eq!(client.set(), &w.reg.seated()[..]);

    // Every term's handoff is on chain; a new client follows them all from the first block.
    let mut late = KeyChain::new(
        CHAIN,
        w.reg.terms[0].key.clone(),
        w.reg.terms[0].set.clone(),
    );
    for term in &w.reg.terms[1..] {
        late.accept(term.handoff.as_ref().unwrap()).unwrap();
    }
    assert_eq!(late, client);
}

#[test]
fn a_local_network_seats_fewer_than_seven_and_cannot_leave_home() {
    let make = |n: u64| -> Vec<(OperatorId, OperatorInfo)> {
        (0..n)
            .map(|i| {
                let info = OperatorInfo {
                    account: account(i),
                    host: i as u32,
                    country: if i % 2 == 0 { *b"DE" } else { *b"FR" },
                    gateway: String::new(),
                };
                (id_of(&secret_project(i)), info)
            })
            .collect()
    };
    let local = |n| Registry::genesis_local(CHAIN, Rules::settled(), make(n), b"key".to_vec());
    assert_eq!(local(0).err(), Some(Refusal::GenesisCount));
    assert_eq!(local(8).err(), Some(Refusal::GenesisCount));
    let reg = local(4).unwrap();
    assert_eq!(reg.seated().len(), 4);
    assert_eq!(reg.quorum(), 3);
    assert_eq!(reg.places.len(), 7);
    assert_eq!(reg.term().set, reg.seated());
    assert_eq!(Registry::decode(&reg.encode()).unwrap(), reg);
    assert_eq!(reg.plan(Ctx { height: 1, day: 0 }), None);
    // Seven through the same door is the launch set itself.
    assert_eq!(
        local(7).unwrap(),
        Registry::genesis(CHAIN, Rules::settled(), make(7), b"key".to_vec()).unwrap()
    );
    // A motion has one byte form.
    let motion = Motion::Advance { to: Stage::Spread };
    assert_eq!(Motion::decode(&motion.encode()), Some(motion));
    assert_eq!(Motion::decode(&[2, 1, 0]), None);
    // Four operators cannot be ready for Spread.
    let mut reg = reg;
    let voter = reg.seated()[0];
    let vote = Input::Vote {
        signer: voter,
        nonce: 0,
        motion,
    };
    assert!(reg.apply(Ctx { height: 2, day: 0 }, vote).is_err());
}

#[test]
fn removal_by_rule_stops_where_a_quorum_would_no_longer_be_in_good_standing() {
    // Ten seated at Shared key: the quorum is seven, so three may be removed and no more.
    let mut w = shared_key();
    assert_eq!((w.reg.seated().len(), w.reg.quorum()), (10, 7));
    for place in [9, 8, 7] {
        w.slash(w.p(place)).unwrap();
    }
    assert_eq!(w.voters().len(), 7);
    let before = w.reg.clone();
    assert_eq!(w.slash(w.p(6)), Err(Refusal::SetFloor));
    assert_eq!(w.slash(w.p(0)), Err(Refusal::SetFloor));
    assert_eq!(w.reg, before, "a held removal changes nothing");
    // The seven still pass a motion and still rekey: the set can act.
    let plan = w.reg.plan(w.ctx).expect("the slashings ask for a rekey");
    assert_eq!((plan.kind, plan.set.len()), (Kind::Rekey, 7));
    w.ceremony();
    assert_eq!((w.reg.seated().len(), w.reg.quorum()), (7, 5));
    // Among seven the quorum is five: two more may go, and the third is held.
    w.slash(w.p(6)).unwrap();
    w.slash(w.p(5)).unwrap();
    assert_eq!(w.slash(w.p(4)), Err(Refusal::SetFloor));
    // An operator that holds no place is no part of the floor.
    w.slash(outsider(30)).unwrap();
}

#[test]
fn a_removal_for_revealed_shares_is_held_at_the_floor_and_not_forgotten() {
    let mut w = shared_key();
    for place in [9, 8, 7] {
        w.slash(w.p(place)).unwrap();
    }
    w.ceremony();
    // Seven seated, quorum five. Two are slashed, so five stand: nobody else may go.
    w.slash(w.p(6)).unwrap();
    w.slash(w.p(5)).unwrap();
    let victim = w.p(0);
    let dealers = w.reg.seated().len() as u32;
    let mut held = Vec::new();
    for _ in 0..2 {
        // A rehearsal changes no set; a real ceremony is what counts reveals against a player.
        let mut outcome = w.outcome();
        outcome.reveals = vec![(victim, dealers)];
        held = w.run(outcome).unwrap();
    }
    // The ceremony is void (a share was published below Minority), and the victim, whose share
    // f + 1 dealers revealed in each of two ceremonies, would now be removed: it is held, with
    // its count kept, because only five of the seven seated are in good standing.
    assert!(
        held.contains(&Event::RemovalHeld {
            operator: victim,
            removal: Removal::Revealed
        }),
        "{held:?}"
    );
    assert!(matches!(w.op(&victim).status, Status::Seated { .. }));
    assert_eq!(w.op(&victim).reveal_ceremonies, 2);
    assert!(w.voters().len() >= w.reg.quorum() as usize);
    assert!(!w.reg.seated().is_empty());

    // The removal is put off, not dropped. The rekey the slashings asked for seats the five in
    // good standing, the victim among them; the quorum of five is four, so the victim can now
    // go, and it does, in that same ceremony, with nothing new revealed.
    let events = w.ceremony();
    assert_eq!((w.reg.seated().len(), w.reg.quorum()), (5, 4));
    assert!(
        events.contains(&Event::Removed {
            operator: victim,
            removal: Removal::Revealed
        }),
        "{events:?}"
    );
    assert_eq!(w.op(&victim).status, Status::Removed(Removal::Revealed));
    assert_eq!(w.voters().len(), 4);
    // It leaves its place at the next ceremony, like any operator removed by rule.
    let plan = w.reg.plan(w.ctx).expect("a removal asks for a ceremony");
    assert!(!plan.set.contains(&victim));
}

#[test]
fn one_void_ceremony_below_minority_increments_counter_without_dropping() {
    let mut w = shared_key();
    w.slash(outsider(0)).unwrap();
    let silent = outsider(1);
    let plan_before = w.reg.plan(w.ctx).expect("rekey due after slash");
    assert!(plan_before.set.contains(&silent));

    // A single void ceremony (even with only 1 dealer revealing, below f + 1) increments the
    // consecutive silent counter to 1 without dropping the operator.
    let mut outcome = w.outcome();
    outcome.reveals = vec![(silent, 1)];
    let round = outcome.round;
    assert_eq!(w.run(outcome), Ok(vec![Event::CeremonyVoid { round }]));
    assert_eq!(w.reg.void_ceremonies.get(&silent), Some(&1));
    assert!(matches!(w.op(&silent).status, Status::Seated { .. }));
    let plan_after = w.reg.plan(w.ctx).expect("rekey still due");
    assert!(plan_after.set.contains(&silent));
    assert_eq!(Registry::decode(&w.reg.encode()), Some(w.reg.clone()));
}

#[test]
fn two_consecutive_void_ceremonies_below_minority_auto_drop_silent_validator() {
    // At SharedKey, a single silent validator revealing to even 1 dealer voids every ceremony
    // because allowed == 0. After MAX_CONSECUTIVE_VOID_CEREMONIES = 2 consecutive void
    // ceremonies, the silent validator is automatically dropped from the next rekey plan.
    assert_eq!(MAX_CONSECUTIVE_VOID_CEREMONIES, 2);
    let mut w = shared_key();
    w.slash(outsider(0)).unwrap();
    let silent = outsider(1);

    let mut first = w.outcome();
    first.reveals = vec![(silent, 1)];
    let r1 = first.round;
    assert_eq!(w.run(first), Ok(vec![Event::CeremonyVoid { round: r1 }]));
    assert_eq!(w.reg.void_ceremonies.get(&silent), Some(&1));
    assert!(w.reg.plan(w.ctx).unwrap().set.contains(&silent));

    // Second consecutive void ceremony drops `silent` from the next rekey plan.
    let mut second = w.outcome();
    second.reveals = vec![(silent, 1)];
    let r2 = second.round;
    let events = w.run(second).unwrap();
    assert_eq!(
        events,
        vec![
            Event::CeremonyVoid { round: r2 },
            Event::Removed {
                operator: silent,
                removal: Removal::Silent,
            },
            Event::SilentDropped {
                operator: silent,
                void_ceremonies: 2,
            },
        ]
    );
    assert_eq!(w.op(&silent).status, Status::Removed(Removal::Silent));
    assert!(!w.reg.void_ceremonies.contains_key(&silent));
    assert_eq!(Registry::decode(&w.reg.encode()), Some(w.reg.clone()));

    let plan = w.reg.plan(w.ctx).expect("rekey still due without silent");
    assert_eq!(plan.kind, Kind::Rekey);
    assert!(!plan.set.contains(&silent));
    // Rekey succeeds without the dropped silent validator.
    w.ceremony();
    assert!(!w.reg.seated().contains(&silent));
    assert_eq!(w.reg.seated().len(), 8);

    // Same auto-drop holds when ceremonies close with `ok == false` and a silent reveal.
    let mut w2 = shared_key();
    w2.slash(outsider(0)).unwrap();
    let silent2 = outsider(2);
    for expected_round in 0..2u32 {
        let mut failed = w2.outcome();
        failed.ok = false;
        failed.reveals = vec![(silent2, 1)];
        let events = w2.run(failed).unwrap();
        if expected_round == 0 {
            assert_eq!(w2.reg.void_ceremonies.get(&silent2), Some(&1));
            assert!(w2.reg.plan(w2.ctx).unwrap().set.contains(&silent2));
        } else {
            assert!(events.contains(&Event::SilentDropped {
                operator: silent2,
                void_ceremonies: 2,
            }));
            assert!(!w2.reg.plan(w2.ctx).unwrap().set.contains(&silent2));
        }
    }
}

#[test]
fn a_successful_ceremony_resets_silent_void_counter_to_zero() {
    let mut w = shared_key();
    w.slash(outsider(0)).unwrap();
    let silent = outsider(1);

    // 1 void ceremony increments counter to 1.
    let mut void_one = w.outcome();
    void_one.reveals = vec![(silent, 1)];
    w.run(void_one).unwrap();
    assert_eq!(w.reg.void_ceremonies.get(&silent), Some(&1));

    // A clean ceremony succeeds and resets the counter to 0.
    w.ceremony();
    assert!(w.reg.void_ceremonies.is_empty());
    assert!(w.reg.seated().contains(&silent));

    // Another single void ceremony later starts back from 1 and does not drop `silent`.
    w.slash(outsider(2)).unwrap();
    let mut void_two = w.outcome();
    void_two.reveals = vec![(silent, 1)];
    w.run(void_two).unwrap();
    assert_eq!(w.reg.void_ceremonies.get(&silent), Some(&1));
    assert!(matches!(w.op(&silent).status, Status::Seated { .. }));
    assert!(w.reg.plan(w.ctx).unwrap().set.contains(&silent));
}
