//! Bot timing: when each bot looks and acts, spread over the act phase the way people do.
use crate::strategies::{Strategy, StrategyDoc};
use crate::{js_round, next_f64};
use mine_core::{
    replay, Action, GameModule, Heat, HeatConfig, HeatEvent, HeatResult, PhaseKind, Rng, Seat,
    SeatInit, SeedSource, View,
};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotTiming {
    /// Nobody acts sooner than this after a phase opens.
    pub react_ms: f64,
    /// The first look falls between these fractions of the phase.
    pub first_from: f64,
    pub first_to: f64,
    /// About how long until a bot that chose to wait looks again.
    pub poll_ms: f64,
    /// About how long between two actions from one bot.
    pub gap_ms: f64,
    /// A bot sends nothing this close to the end of the phase.
    pub tail_ms: f64,
}

pub const BOT_TIMING: BotTiming = BotTiming {
    react_ms: 280.0,
    first_from: 0.08,
    first_to: 0.8,
    poll_ms: 450.0,
    gap_ms: 190.0,
    tail_ms: 120.0,
};

/// What a bot needs of the table it plays at: its view and a way to act. A local heat is one; a
/// client of the chain's gateway is another.
pub trait Table {
    fn view(&self, seat: Seat, at: i64) -> Option<View>;
    /// Send the action and return the events it caused, the same ones `Bots::on_events` must see.
    fn act(&mut self, seat: Seat, action: &Action, at: i64) -> Vec<HeatEvent>;
}

impl<G: GameModule + Clone> Table for Heat<G> {
    fn view(&self, seat: Seat, at: i64) -> Option<View> {
        Heat::view(self, Some(seat), at)
    }

    fn act(&mut self, seat: Seat, action: &Action, at: i64) -> Vec<HeatEvent> {
        Heat::act(self, seat, action, at).1
    }
}

#[derive(Clone, Debug)]
struct Bot {
    seat: Seat,
    strategy: Strategy,
    /// The strategy's own randomness. It starts afresh from (its seed, the phase) at every phase,
    /// so what a strategy draws does not depend on how often the bot got to look before.
    choice_seed: u32,
    choice: Rng,
    /// Times the bot. Never handed to its strategy.
    clock: Rng,
    at: Option<i64>,
    queue: VecDeque<Action>,
}

impl Bot {
    fn reseed(&mut self, phase: usize) {
        let mixed = self.choice_seed ^ (phase as u32).wrapping_add(1).wrapping_mul(0x9e37_79b1);
        self.choice = Rng::seeded(mixed.wrapping_mul(0x85eb_ca6b) as i32);
    }

    fn rest(&mut self) {
        self.at = None;
        self.queue.clear();
    }
}

#[derive(Clone, Debug)]
pub struct Bots {
    timing: BotTiming,
    bots: Vec<Bot>,
    /// When the open act phase ends. None outside one.
    end: Option<i64>,
    tail: f64,
}

impl Bots {
    pub fn new(timing: BotTiming) -> Bots {
        Bots {
            timing,
            bots: Vec::new(),
            end: None,
            tail: 0.0,
        }
    }

    /// Play `seat` from a strategy document. `rng` seeds two generators that share nothing: one
    /// for the strategy's choices and one for the bot's timing. `phase_index` is the table's
    /// count of ended phases now (0 before the heat starts). Add bots before the phase they
    /// first play in opens; they plan when `on_events` sees it open.
    pub fn add_strategy(
        &mut self,
        seat: Seat,
        doc: &StrategyDoc,
        mut rng: Rng,
        phase_index: usize,
    ) -> Result<(), String> {
        let choice_seed = rng.int(1 << 32) as u32;
        let clock = Rng::seeded(rng.int(1 << 32) as u32 as i32);
        let mut bot = Bot {
            seat,
            strategy: Strategy::new(doc)?,
            choice_seed,
            choice: Rng::seeded(choice_seed as i32),
            clock,
            at: None,
            queue: VecDeque::new(),
        };
        bot.reseed(phase_index);
        self.remove(seat);
        self.bots.push(bot);
        self.bots.sort_by_key(|b| b.seat);
        Ok(())
    }

    pub fn remove(&mut self, seat: Seat) {
        self.bots.retain(|b| b.seat != seat);
    }

    /// Tell the bots what the table did. Every event the table emits goes through here, in order.
    pub fn on_events(&mut self, events: &[HeatEvent]) {
        for event in events {
            match event {
                HeatEvent::Phase {
                    at, phase, index, ..
                } if phase.kind == PhaseKind::Act => {
                    let ms = phase.ms as f64;
                    self.end = Some(at + phase.ms);
                    // A short phase keeps a short tail, so bots still play it.
                    self.tail = self.timing.tail_ms.min(ms / 4.0);
                    let (t, tail) = (self.timing, self.tail);
                    for bot in &mut self.bots {
                        bot.reseed(*index);
                        // Two draws averaged: most people act around the middle, a few early, a few late.
                        let u = (next_f64(&mut bot.clock) + next_f64(&mut bot.clock)) / 2.0;
                        let first = ms * (t.first_from + (t.first_to - t.first_from) * u);
                        bot.queue.clear();
                        bot.at = Some(
                            at + js_round(t.react_ms.min(ms / 4.0).max(first.min(ms - tail - 1.0)))
                                as i64,
                        );
                    }
                }
                HeatEvent::Action { .. } => {}
                _ => {
                    self.end = None;
                    self.bots.iter_mut().for_each(Bot::rest);
                }
            }
        }
    }

    /// The next time a bot wants to look or act, or None.
    pub fn next_at(&self) -> Option<i64> {
        self.bots.iter().filter_map(|b| b.at).min()
    }

    /// Let every bot whose moment has come by `now` look and act, in time order. Call it before
    /// the table's own tick at `now`. Returns the events the bots' actions caused.
    pub fn run<T: Table>(&mut self, table: &mut T, now: i64) -> Vec<HeatEvent> {
        let mut out = Vec::new();
        loop {
            let mut next: Option<(usize, i64)> = None;
            for (i, b) in self.bots.iter().enumerate() {
                if let Some(at) = b.at {
                    if at <= now && next.is_none_or(|(_, best)| at < best) {
                        next = Some((i, at));
                    }
                }
            }
            let Some((i, at)) = next else { return out };
            let in_tail = self
                .end
                .is_none_or(|end| at as f64 >= end as f64 - self.tail);
            let timing = self.timing;
            let bot = &mut self.bots[i];
            if in_tail {
                bot.rest();
                continue;
            }
            if bot.queue.is_empty() {
                if let Some(view) = table.view(bot.seat, at) {
                    bot.queue = bot.strategy.decide(&view, &mut bot.choice).into();
                }
            }
            let action = bot.queue.pop_front();
            let jitter = 0.6 + next_f64(&mut bot.clock);
            let wait = if bot.queue.is_empty() {
                timing.poll_ms
            } else {
                timing.gap_ms
            };
            bot.at = Some(at + js_round(wait * jitter).max(1.0) as i64);
            if let Some(action) = action {
                let seat = bot.seat;
                let events = table.act(seat, &action, at);
                self.on_events(&events);
                out.extend(events);
            }
        }
    }
}

/// Run a heat and its bots up to `now` (None: until neither wants the clock), each bot's move
/// and each phase end at its own moment. Returns every event.
pub fn drive<G: GameModule + Clone>(
    heat: &mut Heat<G>,
    bots: &mut Bots,
    now: Option<i64>,
) -> Vec<HeatEvent> {
    let mut out = Vec::new();
    let step = |heat: &mut Heat<G>, bots: &mut Bots, at: i64, out: &mut Vec<HeatEvent>| {
        out.extend(bots.run(heat, at));
        let events = heat.tick(at);
        bots.on_events(&events);
        out.extend(events);
    };
    loop {
        let at = match (heat.next_at(), bots.next_at()) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => match a.or(b) {
                Some(at) => at,
                None => break,
            },
        };
        if now.is_some_and(|now| at > now) {
            break;
        }
        step(heat, bots, at, &mut out);
    }
    if let Some(now) = now {
        step(heat, bots, now, &mut out);
    }
    out
}

#[derive(Clone, Debug)]
pub struct PlayedHeat {
    pub result: HeatResult,
    /// Each round's scores as the round ended. The last entry is the final score.
    pub round_scores: Vec<Vec<i64>>,
    /// The heat's length on its own clock.
    pub ms: i64,
}

/// Play one whole heat with a strategy on every seat, on a clock that jumps from event to event.
/// `field[i]` plays seat i. The same inputs give the same heat as the TypeScript `playHeat`.
pub fn play_heat<G: GameModule + Clone>(
    game: G,
    seed: i32,
    config: HeatConfig,
    field: &[StrategyDoc],
    timing: BotTiming,
) -> Result<PlayedHeat, String> {
    let seats = config.seats;
    let mut heat = Heat::new(
        game.clone(),
        format!("sim-{seed}"),
        config,
        SeedSource::Local(seed.to_string()),
    )?;
    let mut bots = Bots::new(timing);
    for seat in 0..seats {
        let doc = &field[seat % field.len()];
        heat.join(SeatInit {
            name: format!("{} {}", doc.preset, seat + 1),
            bot: true,
            ..SeatInit::default()
        })
        .map_err(|r| r.refused)?;
        bots.add_strategy(
            seat,
            doc,
            Rng::seeded(
                seed.wrapping_mul(0x9e37_79b1_u32 as i32)
                    .wrapping_add(seat as i32),
            ),
            0,
        )?;
    }
    let mut events = heat.start(0)?;
    bots.on_events(&events);
    events.extend(drive(&mut heat, &mut bots, None));
    let ms = events.iter().rev().find_map(|e| {
        if let HeatEvent::Over { at, .. } = e {
            Some(*at)
        } else {
            None
        }
    });
    let (Some(result), Some(ms)) = (heat.result().cloned(), ms) else {
        return Err(format!("{} did not finish", game.id()));
    };
    let round_scores = replay(&result.log, game)?.round_scores;
    Ok(PlayedHeat {
        result,
        round_scores,
        ms,
    })
}
