//! What a seat that knows the house seats' published strategy can take from them.
//!
//! Heats are played on the chain's own game modules, with the house seats moving as the chain
//! moves them (`docs/build/GAMES.md`, "A house seat's move is drawn after the close"): in an open
//! act phase after every other seat, seeing every chip; in a sealed one on the state before the
//! round's picks, each house seat seeing the house seats before it. Three kinds of seat:
//!
//! - **House**: the game's `Port::house`, drawing from a generator nobody else holds.
//! - **Person**: the game's own best strategy (the preset each game's `SIM.md` ranks first, the one
//!   the house played before this measurement), moving in the phase: in an open phase it sees the
//!   seats that moved before it and none of the house seats.
//! - **Reader**: knows the house's published strategy and everything public, and best-responds: for
//!   each move it could make it plays the rest of the round out many times, with the house's
//!   draws, the people's draws and the round's randomness drawn afresh each time (it holds none of
//!   them), and makes the move its own score gains most by on average.
//!
//! The figure for a seat is its paid rate over fair: the paid places it holds (a tie shares the
//! places it spans) over the game's paid places divided by the seats. 1.00 is fair.
#![forbid(unsafe_code)]

use mine_core::{
    check_action, keccak256, rank, Action, GameModule, HeatConfig, PhaseKind, Rng, Seat,
};
use mine_craps::Craps;
use mine_dragon_tiger::DragonTiger;
use mine_dream_catcher::DreamCatcher;
use mine_highlow::HighLow;
use mine_roulette::Roulette;
use mine_table::games::{self, Port, Timing};
use std::collections::BTreeMap;

/// The phone devnet's timing; only the act phases' lengths reach a strategy.
pub const TIMING: Timing = Timing {
    act_ms: 9_000,
    show_ms: 3_000,
    pay_ms: 1_250,
};

/// Who plays a seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The chain's house seat.
    House,
    /// A person playing the game's own best strategy.
    Person,
    /// A seat that best-responds to the house's published strategy.
    Reader,
}

/// What a game gives the measurement beyond the table layer's `Port`.
pub trait Fair: Port
where
    Self::State: Clone + Send + Sync,
{
    /// What a person playing the game's own best strategy sends, `ms_in` into the phase.
    fn person(s: &Self::State, seat: Seat, ms_in: i64, rng: &mut Rng) -> Vec<Action>;

    /// The moves a reader weighs: each a list of actions. By default every legal action that
    /// takes no parameter, and one for each target of an action that takes one.
    fn options(game: &Self, s: &Self::State, seat: Seat) -> Vec<Vec<Action>> {
        singles(game, s, seat, &[])
    }
}

/// Every open legal action as a move of one action, leaving out the kinds in `skip`.
pub fn singles<G: GameModule>(
    game: &G,
    s: &G::State,
    seat: Seat,
    skip: &[&str],
) -> Vec<Vec<Action>> {
    let mut out = Vec::new();
    for spec in game.legal(s, seat) {
        if spec.blocked.is_some() || skip.contains(&spec.kind.as_str()) {
            continue;
        }
        match (spec.params.as_slice(), &spec.targets) {
            ([], _) => out.push(vec![Action::new(&spec.kind)]),
            ([p], Some(targets)) => {
                for t in targets {
                    out.push(vec![Action::new(&spec.kind).with_str(&p.name, t)]);
                }
            }
            _ => {}
        }
    }
    out
}

impl Fair for DragonTiger {
    fn person(s: &Self::State, seat: Seat, _: i64, _: &mut Rng) -> Vec<Action> {
        mine_dragon_tiger::chalk(s, seat)
    }
}

impl Fair for HighLow {
    fn person(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_highlow::contrarian(s, seat, rng)
    }

    fn options(game: &Self, s: &Self::State, seat: Seat) -> Vec<Vec<Action>> {
        // The reader doubles when the house would: in the round that counts double.
        let double = mine_highlow::contrarian(s, seat, &mut Rng::seeded(1))
            .iter()
            .any(|a| a.kind == "double");
        singles(game, s, seat, &["double"])
            .into_iter()
            .map(|mut o| {
                if double {
                    o.push(Action::new("double"));
                }
                o
            })
            .collect()
    }
}

impl Fair for DreamCatcher {
    fn person(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_dream_catcher::dodge(s, seat, rng)
    }
}

impl Fair for Craps {
    fn person(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_craps::house::cover(s, seat, rng)
    }
}

impl Fair for Roulette {
    fn person(s: &Self::State, seat: Seat, ms_in: i64, rng: &mut Rng) -> Vec<Action> {
        mine_roulette::house::any_ground(s, seat, ms_in, rng)
    }

    fn options(game: &Self, s: &Self::State, seat: Seat) -> Vec<Vec<Action>> {
        // The hand as the cap lets it lie on two spots, three chips and two: every ordered pair.
        let spots: Vec<Vec<Action>> = singles(game, s, seat, &[]);
        let mut out = Vec::new();
        for a in &spots {
            for b in &spots {
                if a[0].kind != b[0].kind {
                    let mut o = vec![a[0].clone(); 3];
                    o.extend([b[0].clone(), b[0].clone()]);
                    out.push(o);
                }
            }
        }
        out
    }
}

/// A heat in progress, stepped as `mine_core::Run` steps it: one generator a round, made from the
/// round's seed at its first draw and drawn from by every phase of the round.
#[derive(Clone)]
struct Step<G: GameModule> {
    game: G,
    state: G::State,
    seats: usize,
}

impl<G: Fair> Step<G>
where
    G::State: Clone + Send + Sync,
{
    fn apply(&mut self, seat: Seat, actions: &[Action], ms_in: i64, acted: &mut [bool]) {
        for a in actions {
            if check_action(&self.game.legal(&self.state, seat), a).is_some() {
                continue;
            }
            if let Ok(next) = self.game.apply(&self.state, seat, a, ms_in) {
                self.state = next;
                acted[seat] = true;
            }
        }
    }

    /// Every seat that sent nothing plays the game's idle move.
    fn close(&mut self, acted: &[bool], ms: i64) {
        for (seat, &done) in acted.iter().enumerate().take(self.seats) {
            if done {
                continue;
            }
            for a in self.game.idle(&self.state, seat) {
                if let Ok(next) = self.game.apply(&self.state, seat, &a, ms) {
                    self.state = next;
                }
            }
        }
    }

    /// The house seats' moves, in seat order, each seeing the ones before it.
    fn house(&mut self, roles: &[Role], ms: i64, draws: &mut Rng, acted: &mut [bool]) {
        for (seat, &role) in roles.iter().enumerate().take(self.seats) {
            if role == Role::House {
                let mut rng = fork(draws);
                let actions = G::house(&self.state, seat, ms - 1, &mut rng);
                self.apply(seat, &actions, ms - 1, acted);
            }
        }
    }
}

fn fork(rng: &mut Rng) -> Rng {
    Rng::from_state([
        rng.next_u32(),
        rng.next_u32(),
        rng.next_u32(),
        rng.next_u32() | 1,
    ])
}

/// One act phase: every seat's move, as the chain takes them.
fn act_phase<G: Fair>(step: &mut Step<G>, roles: &[Role], draws: &mut Rng, samples: usize)
where
    G::State: Clone + Send + Sync,
{
    let phase = step.game.phase(&step.state);
    let ms = phase.ms.max(3);
    let mut acted = vec![false; step.seats];
    if phase.sealed {
        // Everyone but the house chooses on the state before the round's picks; the house moves
        // first when the seals open, on a state that holds only the house seats' picks.
        let pre = step.state.clone();
        let mut chosen = Vec::new();
        for (seat, &role) in roles.iter().enumerate().take(step.seats) {
            let actions = match role {
                Role::House => continue,
                Role::Person => G::person(&pre, seat, ms / 2, &mut fork(draws)),
                Role::Reader => read(step, &pre, seat, roles, true, draws, samples),
            };
            chosen.push((seat, actions));
        }
        step.house(roles, ms, draws, &mut acted);
        for (seat, actions) in chosen {
            step.apply(seat, &actions, ms / 2, &mut acted);
        }
    } else {
        for (seat, &role) in roles.iter().enumerate().take(step.seats) {
            if role == Role::Person {
                let actions = G::person(&step.state, seat, ms / 2, &mut fork(draws));
                step.apply(seat, &actions, ms / 2, &mut acted);
            }
        }
        for (seat, &role) in roles.iter().enumerate().take(step.seats) {
            if role == Role::Reader {
                let now = step.state.clone();
                let actions = read(step, &now, seat, roles, false, draws, samples);
                step.apply(seat, &actions, ms - 2, &mut acted);
            }
        }
        step.house(roles, ms, draws, &mut acted);
    }
    step.close(&acted, ms);
}

/// The reader's move: the option its own score gains most by, played out `samples` times.
fn read<G: Fair>(
    step: &Step<G>,
    at: &G::State,
    seat: Seat,
    roles: &[Role],
    sealed: bool,
    draws: &mut Rng,
    samples: usize,
) -> Vec<Action>
where
    G::State: Clone + Send + Sync,
{
    let options = G::options(&step.game, at, seat);
    if options.len() <= 1 {
        return options.into_iter().next().unwrap_or_default();
    }
    let ms = step.game.phase(at).ms.max(3);
    let before = step.game.scores(at)[seat];
    // The same draws for every option, so options are compared on the same futures.
    let seeds: Vec<[u32; 4]> = (0..samples).map(|_| fork(draws).state()).collect();
    let mut best: Option<(i64, usize)> = None;
    for (i, option) in options.iter().enumerate() {
        let mut total = 0i64;
        for seed in &seeds {
            let mut rng = Rng::from_state(*seed);
            let mut sim = Step {
                game: step.game,
                state: at.clone(),
                seats: step.seats,
            };
            let mut acted = vec![false; sim.seats];
            if sealed {
                sim.house(roles, ms, &mut rng, &mut acted);
                for (p, &role) in roles.iter().enumerate().take(sim.seats) {
                    if role == Role::Person {
                        let actions = G::person(at, p, ms / 2, &mut fork(&mut rng));
                        sim.apply(p, &actions, ms / 2, &mut acted);
                    }
                }
                sim.apply(seat, option, ms / 2, &mut acted);
            } else {
                sim.apply(seat, option, ms - 2, &mut acted);
                sim.house(roles, ms, &mut rng, &mut acted);
            }
            sim.close(&acted, ms);
            // The rest of the round, on a generator the reader draws itself.
            loop {
                sim.state = sim.game.advance(&sim.state, &mut rng).0;
                if sim.game.done(&sim.state) || sim.game.phase(&sim.state).kind == PhaseKind::Act {
                    break;
                }
            }
            total += sim.game.scores(&sim.state)[seat] - before;
        }
        if best.is_none_or(|(b, _)| total > b) {
            best = Some((total, i));
        }
    }
    options[best.map_or(0, |(_, i)| i)].clone()
}

/// Each seat's paid places (a tie shares the places it spans) and its share of the pool, after
/// one heat.
pub fn heat<G: Fair>(roles: &[Role], seed: u64, samples: usize) -> Vec<(f64, f64)>
where
    G::State: Clone + Send + Sync,
{
    let game = G::default();
    let seats = roles.len();
    let entry = games::catalogue()
        .iter()
        .find(|g| g.name == game.id())
        .expect("the game is in the catalogue");
    let payout_bps = (entry.payout)(seats).expect("a split");
    let config = HeatConfig {
        game: game.id().to_string(),
        seats,
        buy_in: "1000".into(),
        payout_bps: payout_bps.clone(),
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: (entry.options)(TIMING),
    };
    let init = keccak256(&[b"draupnir/fair/v1".as_slice(), &seed.to_be_bytes()].concat());
    let mut draws = Rng::from_seed(&keccak256(&[init.as_slice(), b"draws"].concat()));
    let state = game
        .init(&config, &mut Rng::from_seed(&init))
        .expect("a heat");
    let mut step = Step { game, state, seats };
    let mut rngs: BTreeMap<u32, Rng> = BTreeMap::new();
    while !step.game.done(&step.state) {
        let phase = step.game.phase(&step.state);
        if phase.kind == PhaseKind::Act {
            act_phase(&mut step, roles, &mut draws, samples);
        }
        let rng = rngs.entry(phase.round).or_insert_with(|| {
            let mut data = init.to_vec();
            data.extend_from_slice(&phase.round.to_be_bytes());
            Rng::from_seed(&keccak256(&data))
        });
        step.state = step.game.advance(&step.state, rng).0;
    }
    shares(&step.game.scores(&step.state), &payout_bps)
}

/// Each seat's paid places and share of the pool, from the final scores.
pub fn shares(scores: &[i64], payout_bps: &[u32]) -> Vec<(f64, f64)> {
    let paid = mine_core::paid_places(payout_bps);
    let mut out = vec![(0.0, 0.0); scores.len()];
    let mut place = 0;
    for group in rank(scores).places {
        let n = group.len();
        let held = (place..place + n).filter(|&p| p < paid).count() as f64 / n as f64;
        let bps: u32 = (place..place + n)
            .map(|p| payout_bps.get(p).copied().unwrap_or(0))
            .sum();
        for &s in &group {
            out[s] = (held, f64::from(bps) / 10_000.0 / n as f64);
        }
        place += n;
    }
    out
}

/// A table: the focal seat's role, and how many house seats and people sit with it.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// The seats in all.
    pub seats: usize,
    /// House seats among them.
    pub house: usize,
}

/// The focal seat's paid rate over fair and its pool share over fair, over `heats` heats from
/// `seed`, the focal seat sitting in a seat drawn afresh each heat. Spread over `threads`.
pub fn measure<G: Fair>(
    shape: Shape,
    focal: Role,
    heats: u64,
    seed: u64,
    samples: usize,
    threads: usize,
) -> (f64, f64)
where
    G::State: Clone + Send + Sync,
{
    let entry = games::catalogue()
        .iter()
        .find(|g| g.name == G::default().id())
        .expect("the game is in the catalogue");
    let places = mine_core::paid_places(&(entry.payout)(shape.seats).expect("a split"));
    let fair_paid = places as f64 / shape.seats as f64;
    let fair_money = 1.0 / shape.seats as f64;
    let sums = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads as u64)
            .map(|t| {
                scope.spawn(move || {
                    let mut sum = (0.0, 0.0);
                    let mut h = t;
                    while h < heats {
                        let id = seed * 1_000_000 + h;
                        let mut pick = Rng::from_seed(&keccak256(&id.to_be_bytes()));
                        let at = pick.int(shape.seats as u64) as usize;
                        let mut roles = vec![Role::Person; shape.seats];
                        roles[at] = focal;
                        // The house seats in seats drawn afresh, never the focal one.
                        let mut free: Vec<usize> = (0..shape.seats).filter(|&s| s != at).collect();
                        mine_core::shuffle(&mut free, &mut pick);
                        for &s in free.iter().take(shape.house) {
                            roles[s] = Role::House;
                        }
                        let (paid, money) = heat::<G>(&roles, id, samples)[at];
                        sum.0 += paid;
                        sum.1 += money;
                        h += threads as u64;
                    }
                    sum
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("a worker"))
            .fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1))
    });
    let n = heats as f64;
    (sums.0 / n / fair_paid, sums.1 / n / fair_money)
}
