//! The wall between a game crate and everything else (GDD 10.2, invariant 5).
//!
//! A game is a Rust crate compiled into the validator's binary. The table layer holds a running
//! heat only through [`Play`], which can take actions, move with the clock, and return scores for
//! its own table. Nothing in it can name an account or an amount of MINE. The catalogue lists
//! every game with the hash of its crate's source, so an agent can check that what it read is
//! what the validators run.
use mine_core::heat::over_phase;
use mine_core::{
    keccak256, paid_places, payout_for, rank_by, Action, GameModule, Hash, Heat, HeatConfig,
    HeatEvent, HeatStatus, Json, Refusal as GameRefusal, Rng, Seat, SeatInit, SeedSource,
};
use mine_craps::Craps;
use mine_dragon_tiger::DragonTiger;
use mine_dream_catcher::DreamCatcher;
use mine_highlow::HighLow;
use mine_kernel::GameId;
use mine_roulette::Roulette;
use mine_skill::HoldTheLine as SkillHoldTheLine;
use mine_skill::{
    Blackjack as SkillBlackjack, Craps as SkillCraps, DragonTiger as SkillDragonTiger,
    Roulette as SkillRoulette, Sprint as SkillSprint, Well as SkillWell,
};

/// A running heat, as the table layer may touch it.
pub trait Play: Send + Sync {
    /// A copy, for the state a block is executed on.
    fn boxed(&self) -> Box<dyn Play>;
    /// Seat the players and begin. `names` are shown at the table; `house[i]` marks the chain's
    /// own house seats, which the table shows as bots, each with the kernel's hold of its buy-in
    /// as its receipt. `table` is the heat's id.
    fn start(
        &mut self,
        table: u64,
        names: &[String],
        house: &[bool],
        now: i64,
    ) -> Result<Vec<HeatEvent>, String>;
    /// Move with the clock.
    fn tick(&mut self, now: i64) -> Vec<HeatEvent>;
    /// One seat's action.
    fn act(
        &mut self,
        seat: Seat,
        action: &Action,
        now: i64,
    ) -> (Option<GameRefusal>, Vec<HeatEvent>);
    /// Give a round its seed. False if it already had one.
    fn set_round_seed(&mut self, round: u32, seed: Hash) -> bool;
    /// Each seat's score now.
    fn scores(&self) -> Vec<i64>;
    /// Where the heat stands.
    fn status(&self) -> HeatStatus;
    /// The round the current phase belongs to, as the game numbers it.
    fn round(&self) -> u32;
    /// The number of the opening the current phase belongs to, counted one after another from
    /// zero (`Heat::opening`): the round as the table layer names it to seats, and the link of a
    /// seat's chain that opens it.
    fn opening(&self) -> u32;
    /// The round, as the game numbers it, whose seed the heat is waiting for.
    fn seed_wanted(&self) -> Option<u32>;
    /// Whether the current phase takes actions.
    fn acting(&self) -> bool;
    /// Whether the current phase takes actions that stay hidden until it ends. On a public chain
    /// such a phase takes seals, and the actions come in the opening window (`state.rs`).
    fn sealed(&self) -> bool;
    /// When the current phase ends on the table's clock, while one is running.
    fn phase_end(&self) -> Option<i64>;
    /// How many phases have ended.
    fn phase_index(&self) -> usize;
    /// When the current phase began, on the table's clock.
    fn phase_started_at(&self) -> i64;
    /// What a house seat sends now, by the game's published house strategy, drawing only from
    /// `seed` (GDD decisions 62 and 64). The table layer calls it at a phase's close with a seed
    /// nobody knew before the close.
    fn house(&self, seat: Seat, now: i64, seed: &Hash) -> Vec<Action>;
    /// What is played for a seat that sealed a choice in the current act phase and did not reveal
    /// it, drawing only from `seed`: the worst the round allows of what it could have committed
    /// (GDD 10.5, "A missed opening"). Nothing for a game with nothing to commit.
    fn withheld(&self, seat: Seat, seed: &Hash) -> Vec<Action>;
    /// The game's tie-break keys as the heat stands: among seats level on score the higher key
    /// ranks first. None for a game without one.
    fn tiebreak(&self) -> Option<Vec<i64>>;
    /// What one seat, or a spectator, may see.
    fn view(&self, seat: Option<Seat>, now: i64) -> Option<Json>;
    /// The heat as the state root commits to it: status, phase, the seats as the table shows
    /// them and the game's whole state. A view is a function of this and the clock.
    fn digest(&self) -> Json;
    /// The log of the heat so far, from which anyone replays it.
    fn log(&self) -> Option<String>;
    /// How the pool is split by place, in basis points: the game's own split for the seats
    /// the heat was made with ([`Game::payout`]).
    fn payout_bps(&self) -> Vec<u32>;
}

/// What the table layer needs of a game crate beyond `GameModule`: the state read back from the
/// JSON the leaf commits to, and the house seats' strategy.
pub trait Port: GameModule + Copy + Default + Send + Sync + 'static
where
    Self::State: Send + Sync,
{
    /// `state_json` read back. None if the JSON is not a state this game writes.
    fn state_from_json(j: &Json) -> Option<Self::State>;
    /// The actions a house seat sends in the current act phase, `ms_in` into it. The table layer
    /// calls it once, when the phase's clock has ended, with the state as every seat left it
    /// and a generator drawn from a seed fixed only after the close (`state.rs`, `house_draw`).
    /// Integer only.
    fn house(s: &Self::State, seat: Seat, ms_in: i64, rng: &mut Rng) -> Vec<Action>;
    /// What a seat's device seals for the round in play, from every action the seat has taken in
    /// it so far: by default the actions as taken. A game whose choice can be said in fewer
    /// actions says so, and refuses, with its own reason, a newest action the engine would refuse.
    fn sealed_list(
        _s: &Self::State,
        _seat: Seat,
        actions: &[Action],
    ) -> Result<Vec<Action>, String> {
        Ok(actions.to_vec())
    }
    /// What is played for a seat that sealed a choice in the current act phase and never revealed
    /// it (`Play::withheld`). Nothing by default: the game's idle move stands.
    fn withheld(_s: &Self::State, _seat: Seat, _rng: &mut Rng) -> Vec<Action> {
        Vec::new()
    }
    /// Mark in the game's view of a seat's table that `sealed` seats have sealed a move in the
    /// sealed phase in play, where the board shows that (High or Low's `locked`). The view is the
    /// game's own; this only says what the leaf's list of seals proves. Nothing by default.
    fn mark_sealed(_table: &mut Json, _sealed: &[Seat]) {}
    /// Whether the cues of a phase that began as `phase` show the luck `s` holds: the pocket, the
    /// dice, the turned cards. A cue that names a result the state does not hold is a gateway's
    /// own. True by default: the game's cues show nothing the view does not.
    fn cues_hold(_s: &Self::State, _phase: &str, _cues: &[Json]) -> bool {
        true
    }
}

/// The amount a cue names, if it names one.
fn cue_amount(cue: &Json) -> Option<i64> {
    cue.get("amount").and_then(Json::as_int)
}

/// Whether a phase event a gateway tells of (`HeatEvent::to_json`) shows only luck the heat a
/// proven leaf commits to (`Play::digest`) holds. Events that are not a phase's hold. A leaf that
/// holds no state of this game holds no event's cues.
pub fn cues_hold<G: Port>(digest: &Json, event: &Json) -> bool
where
    G::State: Clone + Send + Sync,
{
    if event.get("t").and_then(Json::as_str) != Some("phase") {
        return true;
    }
    let Some(state) = digest.get("state").and_then(G::state_from_json) else {
        return false;
    };
    let phase = event
        .get("phase")
        .and_then(|p| p.get("id"))
        .and_then(Json::as_str)
        .unwrap_or("");
    let cues = event.get("cues").and_then(Json::as_arr).unwrap_or(&[]);
    G::cues_hold(&state, phase, cues)
}

impl Port for Roulette {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_roulette::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, ms_in: i64, rng: &mut Rng) -> Vec<Action> {
        mine_roulette::house::any_ground(s, seat, ms_in, rng)
    }
}

impl Port for HighLow {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_highlow::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_highlow::house(s, seat, rng)
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "locked", sealed);
    }
}

impl Port for Craps {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_craps::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_craps::house::house(s, seat, rng)
    }
}

impl Port for DragonTiger {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_dragon_tiger::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_dragon_tiger::house(s, seat, rng)
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "picked", sealed);
    }
}

impl Port for DreamCatcher {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_dream_catcher::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_dream_catcher::house(s, seat, rng)
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "ready", sealed);
    }
}

impl Port for SkillRoulette {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::roulette::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::roulette(s, seat, rng)
    }

    fn withheld(s: &Self::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::roulette_withheld(s, seat, rng)
    }

    fn cues_hold(s: &Self::State, _: &str, cues: &[Json]) -> bool {
        // The wheel lands where the cue says: it must be the pocket the state drew last.
        cues.iter()
            .filter(|c| matches!(c.get("kind").and_then(Json::as_str), Some("spin" | "draw")))
            .all(|c| cue_amount(c).is_some() && cue_amount(c) == s.pockets.last().copied())
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillRoulette,
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| {
                let (spot, worth) = mine_skill::roulette::parse_key(Some(key))?;
                Some(Action::new(spot.id).with_int("worth", worth))
            },
        )
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "placed", sealed);
        mark_kit(table, sealed);
    }
}

impl Port for SkillDragonTiger {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::dragon_tiger::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::dragon_tiger(s, seat, rng)
    }

    fn withheld(s: &Self::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::dragon_tiger_withheld(s, seat, rng)
    }

    fn cues_hold(s: &Self::State, _: &str, cues: &[Json]) -> bool {
        // Each side's turned card is the one the state turned.
        cues.iter()
            .filter(|c| c.get("kind").and_then(Json::as_str) == Some("turn"))
            .all(|c| {
                let card = match c.get("target").and_then(Json::as_str) {
                    Some("side:dragon") => s.out.as_ref().map(|o| o.dragon),
                    Some("side:tiger") => s.out.as_ref().map(|o| o.tiger),
                    _ => None,
                };
                card.is_some() && cue_amount(c) == card
            })
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillDragonTiger,
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| Some(Action::new(key)),
        )
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
        mark_kit(table, sealed);
    }
}

impl Port for SkillCraps {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::craps::state_from_json(j)
    }

    fn cues_hold(s: &Self::State, phase: &str, cues: &[Json]) -> bool {
        // A roll's phase is `roll{n}`, begun as its roll was drawn: the dice are the state's n-th.
        let dice = |phase: &str| {
            let n: usize = phase.strip_prefix("roll")?.parse().ok()?;
            s.rolls.get(n.checked_sub(1)?).copied()
        };
        cues.iter()
            .all(|c| match c.get("kind").and_then(Json::as_str) {
                Some("die") => {
                    let shown = c
                        .get("data")
                        .and_then(|d| d.get("dice"))
                        .and_then(Json::as_arr)
                        .map(|d| d.iter().map(Json::as_int).collect::<Vec<_>>());
                    dice(phase).is_some_and(|d| shown == Some(vec![Some(d[0]), Some(d[1])]))
                        && cue_amount(c) == dice(phase).map(|d| d[0] + d[1])
                }
                Some("land") => dice(phase).is_some_and(|d| cue_amount(c) == Some(d[0] + d[1])),
                _ => true,
            })
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::craps(s, seat, rng)
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillCraps,
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| Some(Action::new(key)),
        )
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
        mark_kit(table, sealed);
    }
}

impl Port for SkillBlackjack {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::blackjack::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::blackjack::house(s, seat, rng)
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillBlackjack,
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| Some(Action::new(key)),
        )
        // Blackjack has no sparks to put on a choice: the choice is said once.
        .map(|mut list| {
            list.truncate(1);
            list
        })
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
        mark_kit(table, sealed);
    }
}

/// The Well's cues against the round the state played. A pour (`pour`) carries the one `result`,
/// the lamp at the water the state drew, and a `reach` for each seat to the bucket it gave up (or
/// the spill); the pay (`pay`) a `win` and a `score` for each seat's gain, a `carry` of the pot
/// only when nobody gained, and the place board's `rank`; an ask (`ask`) each seat's `ante` of the
/// round's stake, or the tie round's `callout`. Any other kind, or a figure the state does not
/// hold, is a gateway's own.
fn well_cues_hold(s: &mine_skill::well::State, phase: &str, cues: &[Json]) -> bool {
    let kind = |c: &Json| c.get("kind").and_then(Json::as_str).map(str::to_string);
    let target = |c: &Json| c.get("target").and_then(Json::as_str).map(str::to_string);
    let seat = |c: &Json| {
        c.get("seat")
            .and_then(Json::as_int)
            .and_then(|i| usize::try_from(i).ok())
            .filter(|&i| i < s.n)
    };
    match phase {
        "pour" => {
            let Some(p) = s.pour.as_ref() else {
                return false;
            };
            let mut results = 0;
            let fair = cues.iter().all(|c| match kind(c).as_deref() {
                Some("result") => {
                    results += 1;
                    target(c).as_deref() == Some("well") && cue_amount(c) == Some(p.water)
                }
                Some("reach") => seat(c).is_some_and(|i| {
                    let Some(Some(b)) = p.spent.get(i) else {
                        return false;
                    };
                    let want = match p.asks.get(i) {
                        Some(Some(_)) => format!("bucket{b}"),
                        _ => "spill".to_string(),
                    };
                    target(c).as_deref() == Some(want.as_str())
                }),
                _ => false,
            });
            fair && results == 1
        }
        "pay" => {
            let Some(p) = s.pour.as_ref() else {
                return false;
            };
            let gain = |c: &Json| {
                seat(c)
                    .and_then(|i| p.gains.get(i).copied())
                    .is_some_and(|g| g > 0 && cue_amount(c) == Some(g))
            };
            cues.iter().all(|c| match kind(c).as_deref() {
                Some("win") | Some("score") => gain(c),
                Some("carry") => {
                    p.gains.iter().all(|&g| g == 0) && cue_amount(c) == Some(p.rolled + p.lost)
                }
                Some("rank") => true,
                _ => false,
            })
        }
        "ask" => {
            let rolled = s.history.last().map_or(0, |p| p.rolled);
            cues.iter().all(|c| match kind(c).as_deref() {
                Some("ante") => {
                    seat(c).is_some()
                        && cue_amount(c).is_some_and(|a| a > 0 && rolled + s.n as i64 * a == s.pot)
                }
                Some("callout") => true,
                _ => false,
            })
        }
        _ => cues.is_empty(),
    }
}

impl Port for SkillSprint {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::sprint::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::sprint::house(s, seat, rng)
    }

    fn withheld(s: &Self::State, seat: Seat, _: &mut Rng) -> Vec<Action> {
        mine_skill::sprint::withheld(s, seat)
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sprint::sealed_list(s, seat, actions)
    }

    /// Sprint gives no cues: any a gateway tells of are its own.
    fn cues_hold(_: &Self::State, _: &str, cues: &[Json]) -> bool {
        cues.is_empty()
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
    }
}

impl Port for SkillWell {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::well::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::well::house(s, seat, rng)
    }

    fn withheld(s: &Self::State, seat: Seat, rng: &mut Rng) -> Vec<Action> {
        mine_skill::well::withheld(s, seat, rng)
    }

    fn cues_hold(s: &Self::State, phase: &str, cues: &[Json]) -> bool {
        well_cues_hold(s, phase, cues)
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillWell::default(),
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| Some(Action::new(key)),
        )
        // The Well has no sparks: the bucket is said once.
        .map(|mut list| {
            list.truncate(1);
            list
        })
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
        mark_kit(table, sealed);
    }
}

/// Hold the Line's cues against the ride the state played. A ride's phase (`show`) must carry the
/// one `result` the state drew (the level the lamp went out at, or the bottom); every `draw` is a
/// lit level above it and names that level's split; every `score` is a seat's gain from the ride.
/// The only other cues are the place board's `rank` there and the tie ride's `callout` as a ride
/// is chosen. Anything else names luck the table does not hold.
fn hold_the_line_cues_hold(
    s: &mine_skill::hold_the_line::State,
    phase: &str,
    cues: &[Json],
) -> bool {
    let kind = |c: &Json| c.get("kind").and_then(Json::as_str).map(str::to_string);
    let target = |c: &Json| c.get("target").and_then(Json::as_str).map(str::to_string);
    if phase != "show" {
        return cues.iter().all(|c| kind(c).as_deref() == Some("callout"));
    }
    let Some(r) = s.result.as_ref() else {
        return false;
    };
    let levels = s.o.levels;
    let bottom = r.out > levels;
    let landed = if bottom {
        "bottom".to_string()
    } else {
        format!("level:{}", r.out)
    };
    let mut results = 0;
    let fair = cues.iter().all(|c| match kind(c).as_deref() {
        Some("result") => {
            results += 1;
            target(c).as_deref() == Some(landed.as_str())
        }
        Some("draw") => {
            let level = target(c)
                .and_then(|t| t.strip_prefix("level:").and_then(|n| n.parse::<i64>().ok()));
            level.is_some_and(|k| {
                k >= 1
                    && k < r.out
                    && k <= levels
                    && cue_amount(c) == r.each.get((k - 1) as usize).copied()
            })
        }
        Some("score") => {
            let seat = c.get("seat").and_then(Json::as_int);
            seat.and_then(|i| usize::try_from(i).ok())
                .and_then(|i| r.gains.get(i).copied())
                .is_some_and(|g| g > 0 && cue_amount(c) == Some(g))
        }
        Some("rank") => true,
        _ => false,
    });
    fair && results == 1
}

impl Port for SkillHoldTheLine {
    fn state_from_json(j: &Json) -> Option<Self::State> {
        mine_skill::hold_the_line::state_from_json(j)
    }

    fn house(s: &Self::State, seat: Seat, _: i64, rng: &mut Rng) -> Vec<Action> {
        mine_skill::house::hold_the_line(s, seat, rng)
    }

    // A silent seat plays nothing more: the idle depth (level 1) stands, and the missed-opening
    // rule scores the seat nothing for the ride. Its light on level 1 goes to nobody.

    fn cues_hold(s: &Self::State, phase: &str, cues: &[Json]) -> bool {
        hold_the_line_cues_hold(s, phase, cues)
    }

    fn sealed_list(s: &Self::State, seat: Seat, actions: &[Action]) -> Result<Vec<Action>, String> {
        mine_skill::sealed_list(
            &SkillHoldTheLine,
            s,
            seat,
            actions,
            |s| &s.kit,
            |key| Some(Action::new(key)),
        )
        // No sparks: a depth is said once.
        .map(|mut list| {
            list.truncate(1);
            list
        })
    }

    fn mark_sealed(table: &mut Json, sealed: &[Seat]) {
        mark(table, "sealed", sealed);
        mark_kit(table, sealed);
    }
}

/// The kit's own list of who has sealed, inside a skill table's view.
fn mark_kit(table: &mut Json, sealed: &[Seat]) {
    if let Json::Obj(fields) = table {
        if let Some(kit) = fields.get_mut("kit") {
            mark(kit, "sealed", sealed);
        }
    }
}

/// Set `table[key][seat]` true for each seat in `sealed`: a board's list of who has chosen.
fn mark(table: &mut Json, key: &str, sealed: &[Seat]) {
    if let Json::Obj(fields) = table {
        if let Some(Json::Arr(list)) = fields.get_mut(key) {
            for &seat in sealed {
                if let Some(l) = list.get_mut(seat) {
                    *l = Json::Bool(true);
                }
            }
        }
    }
}

/// Whether the heat a proven leaf commits to (`Play::digest`) is in a sealed act phase: a seat
/// sends only a seal now, and an action sent openly would be refused in a public block.
pub fn sealed_now<G: Port>(digest: &Json) -> bool
where
    G::State: Clone + Send + Sync,
{
    digest.get("status").and_then(Json::as_str) == Some("Play")
        && digest
            .get("state")
            .and_then(G::state_from_json)
            .is_some_and(|s| {
                let phase = G::default().phase(&s);
                phase.kind == mine_core::PhaseKind::Act && phase.sealed
            })
}

/// What a seat is shown during a sealed phase on its own device: the game's view and legal
/// actions of the proven state with the seat's own sealed `actions` applied, as the engine will
/// apply them at the reveal, and the seats the leaf proves have sealed marked. Only the device
/// that holds the actions can draw it; the chain shows everyone else nothing of them.
pub fn preview<G: Port>(
    digest: &Json,
    seat: Seat,
    actions: &[Action],
    sealed: &[Seat],
) -> Option<(Json, Json)>
where
    G::State: Clone + Send + Sync,
{
    let game = G::default();
    let mut state = digest.get("state").and_then(G::state_from_json)?;
    for action in actions {
        if let Ok(next) = game.apply(&state, seat, action, 0) {
            state = next;
        }
    }
    let mut table = game.view(&state, Some(seat));
    G::mark_sealed(&mut table, sealed);
    let legal = Json::Arr(
        game.legal(&state, seat)
            .iter()
            .map(|a| a.to_json())
            .collect(),
    );
    Some((table, legal))
}

impl<G: Port> Play for Heat<G>
where
    G::State: Clone + Send + Sync,
{
    fn boxed(&self) -> Box<dyn Play> {
        Box::new(self.clone())
    }

    fn start(
        &mut self,
        table: u64,
        names: &[String],
        house: &[bool],
        now: i64,
    ) -> Result<Vec<HeatEvent>, String> {
        for (i, name) in names.iter().enumerate() {
            let bot = house.get(i).copied().unwrap_or(false);
            // A house seat's key in the engine is its seat as well as its name: a name is a
            // key's first six bytes, and the engine refuses one key paying for two seats.
            let key = if bot {
                format!("{name}/{i}")
            } else {
                name.clone()
            };
            let paid = bot.then(|| mine_core::PaidSeat {
                heat: table.to_string(),
                key: key.clone(),
                buy_in: self.config().buy_in.clone(),
                seat: i,
                reference: "kernel-hold".into(),
            });
            self.join(SeatInit {
                name: name.clone(),
                bot,
                key: Some(key),
                paid,
            })
            .map_err(|r| r.refused)?;
        }
        Heat::start(self, now)
    }

    fn tick(&mut self, now: i64) -> Vec<HeatEvent> {
        Heat::tick(self, now)
    }

    fn act(
        &mut self,
        seat: Seat,
        action: &Action,
        now: i64,
    ) -> (Option<GameRefusal>, Vec<HeatEvent>) {
        Heat::act(self, seat, action, now)
    }

    fn set_round_seed(&mut self, round: u32, seed: Hash) -> bool {
        Heat::set_round_seed(self, round, seed)
    }

    fn scores(&self) -> Vec<i64> {
        Heat::scores(self)
    }

    fn status(&self) -> HeatStatus {
        Heat::status(self)
    }

    fn round(&self) -> u32 {
        self.phase().round
    }

    fn opening(&self) -> u32 {
        Heat::opening(self)
    }

    fn seed_wanted(&self) -> Option<u32> {
        Heat::seed_wanted(self)
    }

    fn acting(&self) -> bool {
        self.status() == HeatStatus::Play && self.phase().kind == mine_core::PhaseKind::Act
    }

    fn sealed(&self) -> bool {
        self.acting() && self.phase().sealed
    }

    fn phase_end(&self) -> Option<i64> {
        self.next_at()
    }

    fn phase_index(&self) -> usize {
        Heat::phase_index(self)
    }

    fn phase_started_at(&self) -> i64 {
        Heat::phase_started_at(self)
    }

    fn house(&self, seat: Seat, now: i64, seed: &Hash) -> Vec<Action> {
        let Some(state) = self.state() else {
            return Vec::new();
        };
        if !self.acting() {
            return Vec::new();
        }
        let mut data = b"draupnir/house/v1".to_vec();
        data.extend_from_slice(seed);
        data.extend_from_slice(&(Heat::phase_index(self) as u64).to_be_bytes());
        data.extend_from_slice(&(seat as u32).to_be_bytes());
        let mut rng = Rng::from_seed(&keccak256(&data));
        G::house(state, seat, now - Heat::phase_started_at(self), &mut rng)
    }

    fn withheld(&self, seat: Seat, seed: &Hash) -> Vec<Action> {
        let Some(state) = self.state() else {
            return Vec::new();
        };
        if !self.acting() {
            return Vec::new();
        }
        let mut data = b"draupnir/withheld/v1".to_vec();
        data.extend_from_slice(seed);
        data.extend_from_slice(&(Heat::phase_index(self) as u64).to_be_bytes());
        data.extend_from_slice(&(seat as u32).to_be_bytes());
        let mut rng = Rng::from_seed(&keccak256(&data));
        G::withheld(state, seat, &mut rng)
    }

    fn tiebreak(&self) -> Option<Vec<i64>> {
        Heat::tiebreak(self)
    }

    fn view(&self, seat: Option<Seat>, now: i64) -> Option<Json> {
        Heat::view(self, seat, now).map(|v| v.to_json())
    }

    fn digest(&self) -> Json {
        let seats = Heat::view(self, None, Heat::phase_started_at(self))
            .map(|v| v.seats)
            .unwrap_or_default();
        Json::obj([
            ("status", Json::from(format!("{:?}", self.status()))),
            ("phaseIndex", Json::from(Heat::phase_index(self))),
            ("phaseStartedAt", Json::Int(Heat::phase_started_at(self))),
            ("phaseEnd", self.next_at().map_or(Json::Null, Json::Int)),
            (
                "seats",
                Json::Arr(
                    seats
                        .iter()
                        .map(|s| {
                            Json::obj([
                                ("name", Json::from(&s.name)),
                                ("bot", Json::Bool(s.bot)),
                                ("live", Json::Bool(s.live)),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "state",
                self.state()
                    .map(|s| self.game().state_json(s))
                    .unwrap_or(Json::Null),
            ),
        ])
    }

    fn log(&self) -> Option<String> {
        Heat::log(self).map(|l| mine_core::encode_log(&l))
    }

    fn payout_bps(&self) -> Vec<u32> {
        self.config().payout_bps.clone()
    }
}

/// Check what a gateway says one seat (or a spectator) sees against the heat a proven leaf
/// commits to (`Play::digest`). Every part of a view is a function of the leaf and the clock,
/// so everything but the clock is checked: the game's own view of the proven state, the phase,
/// what the seat may do, every seat's name, score and place. The clock is held to the phase.
pub fn check_view<G: Port>(digest: &Json, view: &Json, seat: Option<Seat>) -> Result<(), String>
where
    G::State: Clone + Send + Sync,
{
    let game = G::default();
    let field = |key: &str| view.get(key).ok_or(format!("the view has no {key}"));
    if field("game")?.as_str() != Some(game.id()) {
        return Err("the view is of another game".into());
    }
    if field("me")?.as_int().map(|s| s as usize) != seat {
        return Err("the view is for another seat".into());
    }
    let state = digest
        .get("state")
        .and_then(G::state_from_json)
        .ok_or("the leaf holds no state of this game")?;
    if *field("table")? != game.view(&state, seat) {
        return Err("the view's table is not the proven one".into());
    }
    let status = digest.get("status").and_then(Json::as_str).unwrap_or("");
    let phase = if status == "Over" {
        let at_end = game.phase(&state);
        mine_core::PhaseSpec {
            round: at_end.round,
            rounds: at_end.rounds,
            ..over_phase()
        }
    } else {
        game.phase(&state)
    };
    if *field("phase")? != phase.to_json() {
        return Err("the view's phase is not the proven one".into());
    }
    let (ms_in, ms_left) = (
        field("msIn")?.as_int().ok_or("msIn")?,
        field("msLeft")?.as_int().ok_or("msLeft")?,
    );
    if ms_in < 0 || ms_left < 0 || ms_in + ms_left != phase.ms {
        return Err("the view's clock is not in its phase".into());
    }
    let legal = field("legal")?.as_arr().unwrap_or(&[]);
    if !legal.is_empty() {
        let open = status == "Play" && phase.kind == mine_core::PhaseKind::Act;
        let want: Vec<Json> = match seat {
            Some(seat) if open => game
                .legal(&state, seat)
                .iter()
                .map(|a| a.to_json())
                .collect(),
            _ => Vec::new(),
        };
        if legal != want.as_slice() {
            return Err("the view's legal actions are not the proven ones".into());
        }
    }
    let scores = game.scores(&state);
    let ranks = rank_by(&scores, game.tiebreak(&state).as_deref()).ranks;
    let named = digest.get("seats").and_then(Json::as_arr).unwrap_or(&[]);
    let shown = field("seats")?.as_arr().unwrap_or(&[]);
    if shown.len() != scores.len() || named.len() != scores.len() {
        return Err("the view seats another number".into());
    }
    for (i, s) in shown.iter().enumerate() {
        let want = Json::obj([
            ("seat", Json::from(i)),
            ("name", named[i].get("name").cloned().unwrap_or(Json::Null)),
            ("bot", named[i].get("bot").cloned().unwrap_or(Json::Null)),
            ("score", Json::Int(scores[i])),
            ("rank", Json::from(ranks[i])),
            ("live", named[i].get("live").cloned().unwrap_or(Json::Null)),
        ]);
        if *s != want {
            return Err(format!("seat {i} is not shown as proven"));
        }
    }
    let split = payout_for(&game, scores.len())?;
    if field("paid")?.as_int() != Some(paid_places(&split) as i64) {
        return Err("the view pays another number of places".into());
    }
    Ok(())
}

/// How long each part of a round lasts at a table (GDD section 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// Betting.
    pub act_ms: i64,
    /// The show phase the result arrives under: the wheel.
    pub show_ms: i64,
    /// Paying.
    pub pay_ms: i64,
}

/// How a game makes a heat: the table's number, the heat's config and its own seed.
type Make = fn(u64, HeatConfig, Hash) -> Result<Box<dyn Play>, String>;

/// One game of the catalogue.
pub struct Game {
    /// Its number, as the kernel suspends it by.
    pub id: GameId,
    /// Its name in a heat's config.
    pub name: &'static str,
    /// One line for a person.
    pub pitch: &'static str,
    /// The fewest and the most seats it plays with.
    pub seats: (usize, usize),
    /// How many times a heat of it opens: one link of each seat's chain for each.
    pub openings: u32,
    /// How many of the game's round numbers one round of scoring spans: 1 for every game but
    /// Blackjack, whose hand is a deal and its decision rounds, each a round of its own. A seat
    /// that misses an opening or stays silent anywhere in the span scores nothing for it.
    pub round_span: u32,
    /// The least a seat's score can change by in one round. A seat that misses an opening is
    /// given exactly this for the round (GDD 10.5, "A missed opening").
    pub worst_round: i64,
    /// The hash of the crate's source, as built into this binary.
    pub source_hash: &'static str,
    /// Its rules as text, for the chain's description.
    pub rules: &'static str,
    /// The options it is played with at a table of this timing.
    pub options: fn(Timing) -> Json,
    /// The fewest house seats a table of it keeps where the chain seats house seats (GDD section 7,
    /// decision 62).
    pub house_min: usize,
    /// Checks a seat's view against the heat a proven leaf commits to: [`check_view`] for this game.
    pub check_view: CheckView,
    /// Whether any act phase of the game is sealed. A client of such a game sends an action in
    /// the clear only when a fresh proven leaf shows the phase in play open (`chain/web`).
    pub sealed_phases: bool,
    /// Whether a proven leaf's heat is in a sealed act phase: [`sealed_now`] for this game.
    pub sealed_now: fn(&Json) -> bool,
    /// A seat's own view of a sealed phase: [`preview`] for this game.
    pub preview: Preview,
    /// How a table of this many seats splits the pool by place: [`payout`] for this game.
    pub payout: Payout,
    /// The game's tie-break keys from the heat a proven leaf commits to: [`tiebreak`] for this game.
    pub tiebreak: fn(&Json) -> Option<Vec<i64>>,
    /// What a seat's device seals for the round in play: [`sealed_list`] for this game.
    pub sealed_list: SealedList,
    /// A move by the game's house strategy for a seat's own client, drawn from a seed of the
    /// client's: [`house_move`] for this game. The chain never calls it.
    pub house_move: HouseMove,
    /// Whether a phase event's cues show only the luck a proven leaf holds: [`cues_hold`] for
    /// this game.
    pub cues_hold: fn(&Json, &Json) -> bool,
    make: Make,
}

/// A game's [`sealed_list`].
pub type SealedList = fn(&Json, Seat, &[Action]) -> Result<Vec<Action>, String>;

/// What a seat's device seals for the round in play at the heat a proven leaf commits to
/// (`Play::digest`), from every action the seat has taken in the round so far
/// (`Port::sealed_list`). A leaf that holds no state of this game leaves the actions as taken.
pub fn sealed_list<G: Port>(
    digest: &Json,
    seat: Seat,
    actions: &[Action],
) -> Result<Vec<Action>, String>
where
    G::State: Clone + Send + Sync,
{
    match digest.get("state").and_then(G::state_from_json) {
        Some(state) => G::sealed_list(&state, seat, actions),
        None => Ok(actions.to_vec()),
    }
}

/// A game's [`house_move`].
pub type HouseMove = fn(&Json, Seat, &Hash) -> Vec<Action>;

/// What the game's house strategy (`Port::house`) plays for `seat` at the heat a proven leaf
/// commits to (`Play::digest`), drawn from `seed`: how an agent that is not a house seat picks a
/// move it then seals. The seed is the agent's own and secret; the chain never calls this, and
/// a house seat's move is drawn by the table layer from a seed fixed after the close.
pub fn house_move<G: Port>(digest: &Json, seat: Seat, seed: &Hash) -> Vec<Action>
where
    G::State: Clone + Send + Sync,
{
    let Some(state) = digest.get("state").and_then(G::state_from_json) else {
        return Vec::new();
    };
    let mut rng = Rng::from_seed(seed);
    G::house(&state, seat, 0, &mut rng)
}

/// The game's tie-break keys (`GameModule::tiebreak`) for the heat a proven leaf commits to
/// (`Play::digest`): what orders seats level on score when the pool is divided. None for a game
/// without one, or a leaf that holds no state of this game.
pub fn tiebreak<G: Port>(digest: &Json) -> Option<Vec<i64>>
where
    G::State: Clone + Send + Sync,
{
    let state = digest.get("state").and_then(G::state_from_json)?;
    G::default().tiebreak(&state)
}

/// A game's [`check_view`].
pub type CheckView = fn(&Json, &Json, Option<Seat>) -> Result<(), String>;

/// A game's [`preview`].
pub type Preview = fn(&Json, Seat, &[Action], &[Seat]) -> Option<(Json, Json)>;

/// A game's [`payout`].
pub type Payout = fn(usize) -> Result<Vec<u32>, String>;

/// How a table of `seats` of this game splits the pool by place, in basis points: the game's own
/// count of paid places (`GameModule::paid`, the TypeScript module's `paid`) split as the
/// framework splits that many (`mine_core::place_split`), or the framework's default where the
/// game declares none. Refused for a seat count the game does not allow.
pub fn payout<G: Port>(seats: usize) -> Result<Vec<u32>, String>
where
    G::State: Clone + Send + Sync,
{
    let game = G::default();
    let range = game.seats();
    if seats < range.min || seats > range.max {
        return Err(format!(
            "{} seats {} to {}",
            game.id(),
            range.min,
            range.max
        ));
    }
    payout_for(&game, seats)
}

impl Game {
    /// A heat of this game for a table. The config's split of the pool is the game's own for the
    /// number of seats ([`payout`]): Craps and Dream Catcher pay two places, Dragon Tiger by seat
    /// count, Roulette and High or Low the framework's default (three at eight seats).
    pub fn heat(
        &self,
        table: u64,
        seats: usize,
        buy_in: u128,
        timing: Timing,
        init: Hash,
    ) -> Result<Box<dyn Play>, String> {
        let config = HeatConfig {
            game: self.name.to_string(),
            seats,
            buy_in: buy_in.to_string(),
            payout_bps: (self.payout)(seats)?,
            scheme: None,
            heats: None,
            tally: None,
            room: None,
            options: (self.options)(timing),
        };
        (self.make)(table, config, init)
    }
}

fn fixed(init: Hash) -> SeedSource {
    SeedSource::Fixed {
        init,
        rounds: Vec::new(),
    }
}

fn make<G: Port>(table: u64, config: HeatConfig, init: Hash) -> Result<Box<dyn Play>, String>
where
    G::State: Clone + Send + Sync,
{
    Ok(Box::new(Heat::new(
        G::default(),
        table.to_string(),
        config,
        fixed(init),
    )?))
}

fn roulette_options(t: Timing) -> Json {
    Json::obj([
        ("betMs", Json::Int(t.act_ms)),
        ("spinMs", Json::Int(t.show_ms)),
        ("payMs", Json::Int(t.pay_ms)),
    ])
}

fn highlow_options(t: Timing) -> Json {
    Json::obj([
        ("pickMs", Json::Int(t.act_ms.clamp(500, 60_000))),
        (
            "showMs",
            Json::Int((t.show_ms + t.pay_ms).clamp(500, 60_000)),
        ),
    ])
}

fn craps_options(t: Timing) -> Json {
    Json::obj([
        ("betMs", Json::Int(t.act_ms.clamp(100, 60_000))),
        ("throwMs", Json::Int(t.show_ms.clamp(0, 60_000))),
        ("payMs", Json::Int(t.pay_ms.clamp(0, 60_000))),
    ])
}

fn dragon_tiger_options(t: Timing) -> Json {
    Json::obj([
        ("pickMs", Json::Int(t.act_ms.clamp(100, 60_000))),
        ("tigerMs", Json::Int(t.show_ms.clamp(0, 60_000))),
        ("payoutMs", Json::Int(t.pay_ms.clamp(0, 60_000))),
    ])
}

fn dream_catcher_options(t: Timing) -> Json {
    Json::obj([
        ("pickMs", Json::Int(t.act_ms.clamp(100, 60_000))),
        ("spinMs", Json::Int(t.show_ms.clamp(0, 60_000))),
        ("payMs", Json::Int(t.pay_ms.clamp(0, 60_000))),
    ])
}

// The skill tables keep their own show and pay phases (the reveal of each lantern, card and roll
// is the table's design); a tier's timing sets only how long a seat has to choose.
fn skill_roulette_options(t: Timing) -> Json {
    Json::obj([("betMs", Json::Int(t.act_ms.clamp(100, 120_000)))])
}

fn skill_dragon_tiger_options(t: Timing) -> Json {
    Json::obj([("pickMs", Json::Int(t.act_ms.clamp(100, 60_000)))])
}

fn skill_craps_options(t: Timing) -> Json {
    Json::obj([("betMs", Json::Int(t.act_ms.clamp(100, 60_000)))])
}

fn skill_sprint_options(t: Timing) -> Json {
    Json::obj([("pickMs", Json::Int(t.act_ms.clamp(100, 60_000)))])
}

fn skill_the_well_options(t: Timing) -> Json {
    Json::obj([("askMs", Json::Int(t.act_ms.clamp(100, 60_000)))])
}

fn skill_blackjack_options(t: Timing) -> Json {
    Json::obj([
        ("decideMs", Json::Int(t.act_ms.clamp(100, 120_000))),
        ("againMs", Json::Int(t.act_ms.clamp(100, 6_000))),
    ])
}

fn skill_hold_the_line_options(t: Timing) -> Json {
    Json::obj([("pickMs", Json::Int(t.act_ms.clamp(100, 60_000)))])
}

/// Roulette's number in the catalogue.
pub const ROULETTE: GameId = GameId(1);
/// High or Low's number in the catalogue.
pub const HIGHLOW: GameId = GameId(2);
/// Social Craps's number in the catalogue.
pub const CRAPS: GameId = GameId(3);
/// Dragon Tiger's number in the catalogue.
pub const DRAGON_TIGER: GameId = GameId(4);
/// Dream Catcher's number in the catalogue.
pub const DREAM_CATCHER: GameId = GameId(5);

/// Roulette with lanterns' number in the catalogue (GDD decision 128).
pub const SKILL_ROULETTE: GameId = GameId(6);
/// Dragon Tiger on two sides' number in the catalogue (GDD section 7).
pub const SKILL_DRAGON_TIGER: GameId = GameId(7);
/// Craps, a shooter's outcome, its number in the catalogue (GDD decisions 134 to 137).
pub const SKILL_CRAPS: GameId = GameId(8);

/// Blackjack on the owner's rules, its number in the catalogue (GDD decision 135).
pub const SKILL_BLACKJACK: GameId = GameId(9);
/// Sprint's number in the catalogue (docs/games/next/sprint.md; table 5 of the ten).
pub const SKILL_SPRINT: GameId = GameId(10);
const SKILL_SPRINT_RULES: &str = "Sprint. Six seats at most, eight rounds in three parts, 3, 3 and 2. Every seat holds the same eight cards, 1 to 8, in the open, and plays each once. Each round has a floor from 5 to 11, drawn when the round before it settles (the first when the table opens) and shown before anyone chooses. Each round every seat puts 100 points in the pot, 200 in the last two rounds, and seals one card. After the seals open every card slips 0 to 4 deeper, a slip drawn for each seat; a card whose depth is past the floor is out. The three deepest left take 5, 3 and 2 parts of the pot, rounded down; seats level on a depth pool the parts of the places they span and share them. A place nobody takes, and what rounding leaves, rolls into the next round, except after the last. A seat that plays nothing plays its lowest card. A seat may burn instead: its highest card is spent and out of the round; a seat that seals and does not reveal burns, and scores nothing that round. The best two scores share the pool; scores level for a paid place are ordered by one last draw.";

/// The Well, its number in the catalogue (`docs/games/next/the-well.md`).
pub const SKILL_THE_WELL: GameId = GameId(11);

const SKILL_THE_WELL_RULES: &str = "The Well. Six seats, six rounds in three parts, 2, 2 and 2. Every seat holds the same seven buckets, 1 to 7, in the open, and uses each once. Each round every seat puts 100 points in the pot, 200 in the last two rounds, and seals one bucket: its ask. After the seals open the water is drawn, a whole number from 0 to 20, each as likely, and poured from the smallest ask up: a level drinks in full while the well holds its ask for every seat on it; the first level it cannot fill shares what is left evenly; every bigger ask gets nothing. The seats that drank split the pot in proportion to the measures they drank, rounded down; what rounding leaves, and a pot nobody drank from, rolls into the next round, except after the last. A seat that chooses nothing asks with its smallest bucket. A seat may spill instead: its biggest bucket is spent and poured nowhere; a seat that seals and does not reveal spills, and scores nothing that round. No sparks. Scores level for a paid place are played off in one more pour, every bucket in hand: the seat that drank more ranks first. The best two scores share the pool.";

/// Hold the Line, one sealed depth a ride, its number in the catalogue
/// (`docs/games/next/hold-the-line.md`).
pub const SKILL_HOLD_THE_LINE: GameId = GameId(12);

const SKILL_BLACKJACK_RULES: &str = "Blackjack. Six seats, six hands in three parts, 2, 2 and 2. Each hand every seat puts 100 points in the pot, 300 in the last two hands, and is dealt two cards face up; the dealer shows one. Every card is drawn on its own, in a full deck's proportions. Then decision rounds: every seat still in seals Hit or Stand, and in a hand's first round may instead seal Back the dealer; the seals open together and each hit's card is drawn after they open. Over 21 is out; a seat on 21, a two-card 21 and a seat that has hit five times stand; a seat that seals nothing stands. When nobody is still in, the dealer draws to 17 and stands on every 17. Of the seats that stood and beat the dealer, the best hand takes the whole pot, shared equally, rounded down, by seats level on it; a two-card 21 beats any other 21. If none beats the dealer, the seats that backed it share the pot, unless a standing hand is level with the dealer: a push. A pot nobody takes, and what rounding leaves, rolls into the next hand, except after the last. A seat that seals and does not reveal stands and scores nothing that hand. Scores level for a paid place are played off in one more hand, Hit or Stand only: a hand over the dealer ranks first, then the better hand. The best two scores share the pool.";
const SKILL_HOLD_THE_LINE_RULES: &str = "Hold the Line. Six seats, six rides in three parts, 2, 2 and 2. Each ride every seat seals one depth from 1 to 6. Every level of the shaft holds 60 points of light, 180 in the last two rides. After the seals open the lamp goes down a level at a time and goes out at one level, drawn from the chain's seed: of 16, level 2 four times, 3 and 4 three times each, 5 and 6 twice each, and twice it reaches the bottom; level 1 is always lit. Each lit level's light is split evenly, rounded down, among the seats whose depth is at least that level; a seat steps off after its own depth and keeps what it took. Seats still on when the lamp goes out keep nothing from the ride. Light nobody took and the odd units of a split are lost; nothing rolls on. A seat that seals nothing steps off at level 1; a seat that seals and does not reveal scores nothing for the ride. No sparks. Scores level for a paid place are played off in one more ride among the tied seats, for order only. The best two scores share the pool.";

const SKILL_ROULETTE_RULES: &str = "Roulette with lanterns. Eight spins in three parts, 3, 3 and 2. Every seat holds eight lanterns worth 1 to 8 and plays each once. Each spin every seat puts 100 points in the pot, 300 in the last two spins, and seals one lantern on one of nine spots: day, night, even, odd, 1-18 and 19-36 are halves, the three dozens are thirds. The wheel has 36 pockets and no zero, and is spun after the seals open. Every seat on a winning spot takes a part of the pot in proportion to its lantern's worth times its spot's number, 2 on a half and 3 on a third, rounded down; what rounding leaves, and a pot nobody won, rolls into the next spin. From the second spin one spark lands on every seat each spin, two in the last two, to at most three held; a spark sealed on a lantern counts the lantern again and is spent won or lost. A seat that places nothing keeps its lanterns and takes nothing; a seat that seals and does not reveal has its largest lantern played on a drawn spot and scores nothing that spin. Scores level for a paid place are played off in one more spin with a spare lantern worth 1. The best three scores share the pool.";

const SKILL_DRAGON_TIGER_RULES: &str = "Dragon Tiger. Eight rounds in three parts, 3, 3 and 2. Every seat holds the same eight cards, 1 to 8, in the open, and plays each once. Each round every seat puts 100 points in the pot, 200 in the last two rounds, and seals one card on Dragon or on Tiger. After the seals open a card is turned for each side, two different cards of one suit, ace to king: the higher side wins, and its seats split the pot in proportion to the cards they played, rounded down; what rounding leaves, and a pot whose side nobody played, rolls into the next round, except after the last. From the second round one spark lands on every seat each round, two in the last two, to at most three held; a spark sealed on a card counts the card again and is spent won or lost. A seat that plays nothing plays its lowest card on Dragon; a seat that seals and does not reveal has its highest card played on a drawn side and scores nothing that round. Scores level for a paid place are played off in one more round. The best three scores share the pool.";

const SKILL_CRAPS_RULES: &str = "Craps. Eight rounds in three parts, 3, 3 and 2. Each round every seat puts 100 points in the pot, 200 in the last two rounds, and seals one choice of 22: Pass, Don't Pass, or Yes or No on a number from 2 to 6 or 8 to 12. After the seals open the shooter rolls two dice: the come-out, then, if it set a point (4, 5, 6, 8, 9 or 10), rolls until the point or a 7. Pass wins on a come-out 7 or 11 or a point made; Don't Pass on a come-out 2, 3 or 12 or a seven out. Yes on a number wins if it is rolled before a 7; No wins if a 7 comes first; one the outcome never decides takes its 100 or 200 back. The winners split the rest of the pot in proportion to their choices' exact fair weights, (win + lose) / win from the shooter's chances (Pass 495/244, Yes 2 exactly 7), rounded down; what rounding leaves, and a pot nobody won, rolls into the next round, except after the last. From the second round one spark lands on every seat each round, two in the last two, to at most three held; a spark sealed on a choice counts its weight again and is spent won or lost. A seat that chooses nothing, or seals and does not reveal, sits the round out. Scores level for a paid place are played off on one more shooter. The best two scores share the pool.";

const ROULETTE_RULES: &str = "Roulette. Six spins that count x1, x1, x2, x2, x3, x3. Each spin every seat is dealt five chips of 100 points and has nine seconds to place them, one chip a tap, at most three on a spot, on nine spots: day, night, even, odd, 1-18 and 19-36 pay double, the three dozens pay triple. Betting ends early once every seat has placed all five. A winning spot pays what its largest bet would have returned alone, shared among the bets on it in proportion to their chips, rounded down. On 0 and 00 nobody scores. A seat that places nothing gets one chip placed for it on its last spot. The score is the points won, times the spin's multiplier. The best three scores share the pool.";

const HIGHLOW_RULES: &str = "High or Low. Five rounds; the last counts double. One card is face up, ace low to king. Every seat secretly calls the next card high or low; the next card is never the same rank. The seats that called it split a pot of 120 points, rounded down, so right and alone takes it all. Once a heat a seat may double its call after making it. A seat that calls nothing scores nothing that round. Calls are sealed until the card turns. The best scores share the pool.";

const CRAPS_RULES: &str = "Social Craps. Eight rolls of two dice. Each roll every seat puts one chip on one number from 4 to 10, in the open; a chip cannot be moved once down. Each seat's chip adds its ante to the pot: 100 points on the first roll, 25 more each roll after. The seats on the number rolled split the pot, rounded down; one seat alone on it takes the pot three times. A pot nobody won stays for the next roll, except after the last. A seat that places nothing stands nowhere. Betting ends early once every seat has placed its chip. The best two scores share the pool.";

const DRAGON_TIGER_RULES: &str = "Dragon Tiger. Eight rounds; the last four count double. Dragon's card is face up, never lower than a 4 or higher than a 10, from a shoe of eight decks. Every seat secretly picks Dragon or Tiger; the picks are sealed until they open together. A seat that picks nothing is put on the favourite. Tiger's card is drawn from the shoe; a card of Dragon's rank is put aside and Tiger draws again. The seats on the higher card split everyone's chips, 100 a seat a round (200 when the round counts double), rounded down, so the fewer on a side, the more each takes. Nobody on the winning side, nobody is paid. The best scores share the pool.";

const DREAM_CATCHER_RULES: &str = "Dream Catcher. Eight spins of a wheel of 24 panes; the last four count double. The numbers are 1, 2, 5, 10, 20 and 40, on 9, 6, 3, 2, 1 and 1 panes, and pay 100, 200, 400, 700, 1,100 and 1,600 points; two panes multiply every prize by 2 and by 3 and spin again, at most twice a spin. Every seat secretly picks one number; the picks are sealed until they turn over together. A seat that picks nothing stays on the number it was on, the lowest on the first spin. The seats on the number the wheel stops on split its prize, rounded down; one seat alone takes it all. A prize nobody takes grows by the number's own points for the next spin. The best two scores share the pool.";

static CATALOGUE: &[Game] = &[
    Game {
        id: ROULETTE,
        name: "roulette",
        pitch: mine_roulette::PITCH,
        seats: (2, 8),
        openings: 6,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_ROULETTE_SOURCE_HASH"),
        rules: ROULETTE_RULES,
        options: roulette_options,
        house_min: 4,
        check_view: check_view::<Roulette>,
        sealed_phases: false,
        sealed_now: sealed_now::<Roulette>,
        preview: preview::<Roulette>,
        payout: payout::<Roulette>,
        tiebreak: tiebreak::<Roulette>,
        sealed_list: sealed_list::<Roulette>,
        house_move: house_move::<Roulette>,
        cues_hold: cues_hold::<Roulette>,
        make: make::<Roulette>,
    },
    Game {
        id: HIGHLOW,
        name: "highlow",
        pitch: mine_highlow::PITCH,
        seats: (2, 8),
        openings: 5,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_HIGHLOW_SOURCE_HASH"),
        rules: HIGHLOW_RULES,
        options: highlow_options,
        house_min: 0,
        check_view: check_view::<HighLow>,
        sealed_phases: true,
        sealed_now: sealed_now::<HighLow>,
        preview: preview::<HighLow>,
        payout: payout::<HighLow>,
        tiebreak: tiebreak::<HighLow>,
        sealed_list: sealed_list::<HighLow>,
        house_move: house_move::<HighLow>,
        cues_hold: cues_hold::<HighLow>,
        make: make::<HighLow>,
    },
    Game {
        id: CRAPS,
        name: "craps",
        pitch: mine_craps::PITCH,
        seats: (2, 8),
        openings: 8,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_CRAPS_SOURCE_HASH"),
        rules: CRAPS_RULES,
        options: craps_options,
        house_min: 3,
        check_view: check_view::<Craps>,
        sealed_phases: false,
        sealed_now: sealed_now::<Craps>,
        preview: preview::<Craps>,
        payout: payout::<Craps>,
        tiebreak: tiebreak::<Craps>,
        sealed_list: sealed_list::<Craps>,
        house_move: house_move::<Craps>,
        cues_hold: cues_hold::<Craps>,
        make: make::<Craps>,
    },
    Game {
        id: DRAGON_TIGER,
        name: "dragon-tiger",
        pitch: mine_dragon_tiger::PITCH,
        seats: (2, 8),
        openings: 8,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_DRAGON_TIGER_SOURCE_HASH"),
        rules: DRAGON_TIGER_RULES,
        options: dragon_tiger_options,
        house_min: 0,
        check_view: check_view::<DragonTiger>,
        sealed_phases: true,
        sealed_now: sealed_now::<DragonTiger>,
        preview: preview::<DragonTiger>,
        payout: payout::<DragonTiger>,
        tiebreak: tiebreak::<DragonTiger>,
        sealed_list: sealed_list::<DragonTiger>,
        house_move: house_move::<DragonTiger>,
        cues_hold: cues_hold::<DragonTiger>,
        make: make::<DragonTiger>,
    },
    Game {
        id: DREAM_CATCHER,
        name: "dream-catcher",
        pitch: mine_dream_catcher::PITCH,
        seats: (2, 8),
        openings: 8,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_DREAM_CATCHER_SOURCE_HASH"),
        rules: DREAM_CATCHER_RULES,
        options: dream_catcher_options,
        house_min: 4,
        check_view: check_view::<DreamCatcher>,
        sealed_phases: true,
        sealed_now: sealed_now::<DreamCatcher>,
        preview: preview::<DreamCatcher>,
        payout: payout::<DreamCatcher>,
        tiebreak: tiebreak::<DreamCatcher>,
        sealed_list: sealed_list::<DreamCatcher>,
        house_move: house_move::<DreamCatcher>,
        cues_hold: cues_hold::<DreamCatcher>,
        make: make::<DreamCatcher>,
    },
    Game {
        id: SKILL_ROULETTE,
        name: mine_skill::roulette::ID,
        pitch: mine_skill::roulette::PITCH,
        seats: (2, 8),
        // Eight rounds, and the tie round for a paid place.
        openings: 9,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_ROULETTE_RULES,
        options: skill_roulette_options,
        house_min: 4,
        check_view: check_view::<SkillRoulette>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillRoulette>,
        preview: preview::<SkillRoulette>,
        payout: payout::<SkillRoulette>,
        tiebreak: tiebreak::<SkillRoulette>,
        sealed_list: sealed_list::<SkillRoulette>,
        house_move: house_move::<SkillRoulette>,
        cues_hold: cues_hold::<SkillRoulette>,
        make: make::<SkillRoulette>,
    },
    Game {
        id: SKILL_DRAGON_TIGER,
        name: mine_skill::dragon_tiger::ID,
        pitch: mine_skill::dragon_tiger::PITCH,
        seats: (2, 8),
        // Eight rounds, and the tie round for a paid place.
        openings: 9,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_DRAGON_TIGER_RULES,
        options: skill_dragon_tiger_options,
        house_min: 4,
        check_view: check_view::<SkillDragonTiger>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillDragonTiger>,
        preview: preview::<SkillDragonTiger>,
        payout: payout::<SkillDragonTiger>,
        tiebreak: tiebreak::<SkillDragonTiger>,
        sealed_list: sealed_list::<SkillDragonTiger>,
        house_move: house_move::<SkillDragonTiger>,
        cues_hold: cues_hold::<SkillDragonTiger>,
        make: make::<SkillDragonTiger>,
    },
    Game {
        id: SKILL_CRAPS,
        name: mine_skill::craps::ID,
        pitch: mine_skill::craps::PITCH,
        seats: (2, 8),
        // Eight rounds, and the tie round for a paid place.
        openings: 9,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_CRAPS_RULES,
        options: skill_craps_options,
        house_min: 3,
        check_view: check_view::<SkillCraps>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillCraps>,
        preview: preview::<SkillCraps>,
        payout: payout::<SkillCraps>,
        tiebreak: tiebreak::<SkillCraps>,
        sealed_list: sealed_list::<SkillCraps>,
        house_move: house_move::<SkillCraps>,
        cues_hold: cues_hold::<SkillCraps>,
        make: make::<SkillCraps>,
    },
    Game {
        id: SKILL_BLACKJACK,
        name: mine_skill::blackjack::ID,
        pitch: mine_skill::blackjack::PITCH,
        seats: (2, 6),
        // Six hands and the tie hand; each a deal and at most five decision rounds.
        openings: 42,
        round_span: mine_skill::blackjack::SPAN,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_BLACKJACK_RULES,
        options: skill_blackjack_options,
        house_min: 3,
        check_view: check_view::<SkillBlackjack>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillBlackjack>,
        preview: preview::<SkillBlackjack>,
        payout: payout::<SkillBlackjack>,
        tiebreak: tiebreak::<SkillBlackjack>,
        sealed_list: sealed_list::<SkillBlackjack>,
        house_move: house_move::<SkillBlackjack>,
        cues_hold: cues_hold::<SkillBlackjack>,
        make: make::<SkillBlackjack>,
    },
    Game {
        id: SKILL_SPRINT,
        name: mine_skill::sprint::ID,
        pitch: mine_skill::sprint::PITCH,
        seats: (2, 6),
        // Eight rounds; a level paid place is settled by a draw, not a round.
        openings: 8,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_SPRINT_RULES,
        options: skill_sprint_options,
        house_min: 3,
        check_view: check_view::<SkillSprint>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillSprint>,
        preview: preview::<SkillSprint>,
        payout: payout::<SkillSprint>,
        tiebreak: tiebreak::<SkillSprint>,
        sealed_list: sealed_list::<SkillSprint>,
        house_move: house_move::<SkillSprint>,
        cues_hold: cues_hold::<SkillSprint>,
        make: make::<SkillSprint>,
    },
    Game {
        id: SKILL_THE_WELL,
        name: mine_skill::well::ID,
        pitch: mine_skill::well::PITCH,
        seats: (2, 6),
        // Six rounds, and the tie round for a paid place.
        openings: 7,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_THE_WELL_RULES,
        options: skill_the_well_options,
        house_min: 3,
        check_view: check_view::<SkillWell>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillWell>,
        preview: preview::<SkillWell>,
        payout: payout::<SkillWell>,
        tiebreak: tiebreak::<SkillWell>,
        sealed_list: sealed_list::<SkillWell>,
        house_move: house_move::<SkillWell>,
        cues_hold: cues_hold::<SkillWell>,
        make: make::<SkillWell>,
    },
    Game {
        id: SKILL_HOLD_THE_LINE,
        name: mine_skill::hold_the_line::ID,
        pitch: mine_skill::hold_the_line::PITCH,
        seats: (2, 6),
        // Six rides, and the tie ride for a paid place.
        openings: 7,
        round_span: 1,
        worst_round: 0,
        source_hash: env!("MINE_SKILL_SOURCE_HASH"),
        rules: SKILL_HOLD_THE_LINE_RULES,
        options: skill_hold_the_line_options,
        house_min: 3,
        check_view: check_view::<SkillHoldTheLine>,
        sealed_phases: true,
        sealed_now: sealed_now::<SkillHoldTheLine>,
        preview: preview::<SkillHoldTheLine>,
        payout: payout::<SkillHoldTheLine>,
        tiebreak: tiebreak::<SkillHoldTheLine>,
        sealed_list: sealed_list::<SkillHoldTheLine>,
        house_move: house_move::<SkillHoldTheLine>,
        cues_hold: cues_hold::<SkillHoldTheLine>,
        make: make::<SkillHoldTheLine>,
    },
    #[cfg(feature = "testgames")]
    Game {
        id: testgame::BREAKS,
        name: "breaks",
        pitch: "A game that breaks its contract in a chosen round. For tests only.",
        seats: (2, 8),
        openings: 4,
        round_span: 1,
        worst_round: 0,
        source_hash: "test",
        rules: "For tests only.",
        options: testgame::options,
        house_min: 0,
        check_view: check_view::<testgame::Breaks>,
        sealed_phases: false,
        sealed_now: sealed_now::<testgame::Breaks>,
        preview: preview::<testgame::Breaks>,
        payout: payout::<testgame::Breaks>,
        tiebreak: tiebreak::<testgame::Breaks>,
        sealed_list: sealed_list::<testgame::Breaks>,
        house_move: house_move::<testgame::Breaks>,
        cues_hold: cues_hold::<testgame::Breaks>,
        make: make::<testgame::Breaks>,
    },
];

/// The hash of the engine's source, as built into this binary.
pub const ENGINE_SOURCE_HASH: &str = env!("MINE_CORE_SOURCE_HASH");

/// Every game compiled into this binary.
pub fn catalogue() -> &'static [Game] {
    CATALOGUE
}

/// One game by its number.
pub fn game(id: GameId) -> Option<&'static Game> {
    CATALOGUE.iter().find(|g| g.id == id)
}

/// A game that scores a point for each `tap` and breaks its contract when told to, so that the
/// fault rule (invariant 8) can be tested on a real heat.
#[cfg(feature = "testgames")]
pub mod testgame {
    use super::*;
    use mine_core::{ActionSpec, Cue, PhaseKind, PhaseSpec, Rng, SeatRange};

    /// Its number.
    pub const BREAKS: GameId = GameId(9_000);

    /// Four rounds of one act phase and one show phase. A seat may `tap` once a round for a point
    /// and anyone may `break`, which makes the next advance return the wrong number of scores.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Breaks;

    /// Its state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BreaksState {
        seats: usize,
        round: u32,
        show: bool,
        scores: Vec<i64>,
        tapped: Vec<bool>,
        broken: bool,
        act_ms: i64,
        show_ms: i64,
    }

    pub(super) fn options(t: Timing) -> Json {
        Json::obj([
            ("actMs", Json::Int(t.act_ms)),
            ("showMs", Json::Int(t.show_ms + t.pay_ms)),
        ])
    }

    impl Port for Breaks {
        fn state_from_json(_: &Json) -> Option<BreaksState> {
            None
        }

        fn house(_: &BreaksState, _: Seat, _: i64, _: &mut Rng) -> Vec<Action> {
            Vec::new()
        }
    }

    impl GameModule for Breaks {
        type State = BreaksState;

        fn id(&self) -> &'static str {
            "breaks"
        }
        fn name(&self) -> &'static str {
            "Breaks"
        }
        fn pitch(&self) -> &'static str {
            "For tests only."
        }
        fn seats(&self) -> SeatRange {
            SeatRange {
                min: 2,
                max: 8,
                default: 8,
            }
        }
        fn configure(&self, options: &Json) -> Result<Json, String> {
            Ok(options.clone())
        }
        fn init(&self, config: &HeatConfig, _: &mut Rng) -> Result<BreaksState, String> {
            let ms = |key: &str| {
                config
                    .options
                    .get(key)
                    .and_then(Json::as_int)
                    .unwrap_or(1000)
            };
            Ok(BreaksState {
                seats: config.seats,
                round: 0,
                show: false,
                scores: vec![0; config.seats],
                tapped: vec![false; config.seats],
                broken: false,
                act_ms: ms("actMs"),
                show_ms: ms("showMs"),
            })
        }
        fn phase(&self, s: &BreaksState) -> PhaseSpec {
            let (id, kind, ms) = if s.show {
                ("show", PhaseKind::Show, s.show_ms)
            } else {
                ("act", PhaseKind::Act, s.act_ms)
            };
            PhaseSpec {
                id: id.into(),
                kind,
                line: String::new(),
                ms,
                sealed: false,
                round: s.round,
                rounds: 4,
                multiplier: 1,
                part: None,
                grace_ms: None,
            }
        }
        fn legal(&self, s: &BreaksState, _: Seat) -> Vec<ActionSpec> {
            if s.show {
                return Vec::new();
            }
            ["tap", "break"]
                .iter()
                .map(|kind| ActionSpec {
                    kind: kind.to_string(),
                    label: kind.to_string(),
                    keys: String::new(),
                    group: String::new(),
                    params: Vec::new(),
                    targets: None,
                    target_labels: None,
                    blocked: None,
                })
                .collect()
        }
        fn apply(
            &self,
            s: &BreaksState,
            seat: Seat,
            action: &Action,
            _: i64,
        ) -> Result<BreaksState, GameRefusal> {
            let mut next = s.clone();
            match action.kind.as_str() {
                "tap" if !s.tapped[seat] => next.tapped[seat] = true,
                "break" => next.broken = true,
                _ => return Err(GameRefusal::new("not now")),
            }
            Ok(next)
        }
        fn idle(&self, _: &BreaksState, _: Seat) -> Vec<Action> {
            Vec::new()
        }
        fn advance(&self, s: &BreaksState, rng: &mut Rng) -> (BreaksState, Vec<Cue>) {
            let mut next = s.clone();
            if s.show {
                next.show = false;
                next.round += 1;
                next.tapped = vec![false; s.seats];
            } else {
                // One draw a round, so that the round needs its seed like a real game's.
                let lucky = rng.int(s.seats as u64) as usize;
                for seat in 0..s.seats {
                    if s.tapped[seat] {
                        next.scores[seat] += if seat == lucky { 3 } else { 1 };
                    }
                }
                next.show = true;
            }
            (next, Vec::new())
        }
        fn view(&self, s: &BreaksState, _: Option<Seat>) -> Json {
            self.state_json(s)
        }
        fn scores(&self, s: &BreaksState) -> Vec<i64> {
            if s.broken && s.show {
                // The broken contract: one score too few.
                return s.scores[1..].to_vec();
            }
            s.scores.clone()
        }
        fn done(&self, s: &BreaksState) -> bool {
            s.round >= 4
        }
        fn state_json(&self, s: &BreaksState) -> Json {
            Json::obj([
                ("round", Json::from(s.round)),
                ("show", Json::Bool(s.show)),
                ("scores", Json::arr(s.scores.iter().copied())),
                ("tapped", Json::arr(s.tapped.iter().copied())),
                ("broken", Json::Bool(s.broken)),
            ])
        }
    }
}

#[cfg(test)]
mod hold_the_line_cues {
    use super::*;
    use mine_core::Cue;

    /// Every ride of a heat, its phase id and the cues the game gave as it began, with the state.
    fn heat() -> Vec<(String, mine_skill::hold_the_line::State, Vec<Json>)> {
        let g = SkillHoldTheLine;
        let config = HeatConfig {
            game: "hold-the-line".into(),
            seats: 6,
            buy_in: "0".into(),
            payout_bps: vec![6500, 3500],
            scheme: None,
            heats: None,
            tally: None,
            room: None,
            options: Json::obj::<&str>([]),
        };
        let mut rng = Rng::seeded(7);
        let mut s = g.init(&config, &mut rng).unwrap();
        let mut out = Vec::new();
        for ride in 0..40 {
            if g.done(&s) {
                break;
            }
            for seat in 0..6 {
                if !g.legal(&s, seat).is_empty() {
                    let d = (seat + ride) % 6 + 1;
                    s = g
                        .apply(&s, seat, &Action::new(&format!("d{d}")), 0)
                        .unwrap();
                }
            }
            let (next, cues) = g.advance(&s, &mut rng);
            s = next;
            let phase = g.phase(&s).id;
            out.push((phase, s.clone(), cues.iter().map(|c| c.to_json()).collect()));
        }
        out
    }

    fn with(cue: &Json, key: &str, value: Json) -> Json {
        let Json::Obj(mut m) = cue.clone() else {
            panic!()
        };
        m.insert(key.into(), value);
        Json::Obj(m)
    }

    #[test]
    fn the_cues_a_ride_gives_hold_and_any_other_draw_or_result_does_not() {
        let played = heat();
        assert!(played.iter().filter(|(p, ..)| p == "show").count() >= 6);
        for (phase, s, cues) in &played {
            assert!(hold_the_line_cues_hold(s, phase, cues), "{phase}: {cues:?}");
            if phase != "show" {
                continue;
            }
            let r = s.result.as_ref().unwrap();
            for (i, c) in cues.iter().enumerate() {
                let kind = c.get("kind").and_then(Json::as_str).unwrap();
                let mut bad = cues.clone();
                match kind {
                    // The lamp out at another level, or at the bottom when it went out.
                    "result" => {
                        let other = if r.out > s.o.levels {
                            "level:2".to_string()
                        } else {
                            "bottom".to_string()
                        };
                        bad[i] = with(c, "target", Json::from(other.as_str()));
                    }
                    "draw" => bad[i] = with(c, "amount", Json::Int(cue_amount(c).unwrap() + 1)),
                    "score" => bad[i] = with(c, "amount", Json::Int(cue_amount(c).unwrap() + 1)),
                    _ => continue,
                }
                assert!(
                    !hold_the_line_cues_hold(s, phase, &bad),
                    "{kind} changed and still held"
                );
            }
            // No result at all, two results, a lit level under the dark one, a kind it never gives.
            let none: Vec<Json> = cues
                .iter()
                .filter(|c| c.get("kind").and_then(Json::as_str) != Some("result"))
                .cloned()
                .collect();
            assert!(!hold_the_line_cues_hold(s, phase, &none));
            let res = cues
                .iter()
                .find(|c| c.get("kind").and_then(Json::as_str) == Some("result"))
                .unwrap();
            assert!(!hold_the_line_cues_hold(
                s,
                phase,
                &[cues.clone(), vec![res.clone()]].concat()
            ));
            if r.out <= s.o.levels {
                let under = Cue::new("draw", 0, 100)
                    .target(format!("level:{}", r.out))
                    .amount(0)
                    .to_json();
                assert!(!hold_the_line_cues_hold(
                    s,
                    phase,
                    &[cues.clone(), vec![under]].concat()
                ));
            }
            let odd = Cue::new("spin", 0, 100).amount(3).to_json();
            assert!(!hold_the_line_cues_hold(
                s,
                phase,
                &[cues.clone(), vec![odd]].concat()
            ));
        }
        // A ride's cues in a phase that plays no ride.
        let (_, s, cues) = played.iter().find(|(p, ..)| p == "show").unwrap();
        assert!(!hold_the_line_cues_hold(s, "pick", cues));
    }
}

#[cfg(test)]
mod well_and_sprint_cues {
    use super::*;
    use mine_core::{Cue, GameModule};

    fn config(game: &str) -> HeatConfig {
        HeatConfig {
            game: game.into(),
            seats: 6,
            buy_in: "0".into(),
            payout_bps: vec![6500, 3500],
            scheme: None,
            heats: None,
            tally: None,
            room: None,
            options: Json::obj::<&str>([]),
        }
    }

    /// Every phase of a heat, its id and the cues the game gave as it began, with the state.
    fn heat<G: GameModule>(g: &G, game: &str, seed: i32) -> Vec<(String, G::State, Vec<Json>)>
    where
        G::State: Clone,
    {
        let mut rng = Rng::seeded(seed);
        let mut s = g.init(&config(game), &mut rng).unwrap();
        let mut out = Vec::new();
        for step in 0..80 {
            if g.done(&s) {
                break;
            }
            for seat in 0..6 {
                let legal = g.legal(&s, seat);
                if legal.is_empty() {
                    continue;
                }
                let spec = &legal[(seat + step) % legal.len()];
                if let Ok(next) = g.apply(&s, seat, &Action::new(&spec.kind), 0) {
                    s = next;
                }
            }
            let (next, cues) = g.advance(&s, &mut rng);
            s = next;
            let phase = g.phase(&s).id;
            out.push((phase, s.clone(), cues.iter().map(|c| c.to_json()).collect()));
        }
        out
    }

    fn with(cue: &Json, key: &str, value: Json) -> Json {
        let Json::Obj(mut m) = cue.clone() else {
            panic!()
        };
        m.insert(key.into(), value);
        Json::Obj(m)
    }

    #[test]
    fn the_wells_cues_hold_and_any_changed_figure_or_other_kind_does_not() {
        let g = SkillWell::default();
        let mut checked = 0;
        for seed in [3, 7, 11, 19] {
            let played = heat(&g, "the-well", seed);
            assert!(played.iter().filter(|(p, ..)| p == "pour").count() >= 6);
            for (phase, s, cues) in &played {
                assert!(well_cues_hold(s, phase, cues), "{phase}: {cues:?}");
                for (i, c) in cues.iter().enumerate() {
                    let kind = c.get("kind").and_then(Json::as_str).unwrap();
                    let mut bad = cues.clone();
                    match kind {
                        "result" | "win" | "score" | "carry" | "ante" => {
                            bad[i] = with(c, "amount", Json::Int(cue_amount(c).unwrap() + 1))
                        }
                        "reach" => bad[i] = with(c, "target", Json::from("bucket99")),
                        _ => continue,
                    }
                    checked += 1;
                    assert!(
                        !well_cues_hold(s, phase, &bad),
                        "{phase}: {kind} changed and still held"
                    );
                }
                let odd = Cue::new("spin", 0, 100).amount(3).to_json();
                assert!(!well_cues_hold(
                    s,
                    phase,
                    &[cues.clone(), vec![odd]].concat()
                ));
                if phase == "pour" {
                    // A pour with no result, or with two.
                    let none: Vec<Json> = cues
                        .iter()
                        .filter(|c| c.get("kind").and_then(Json::as_str) != Some("result"))
                        .cloned()
                        .collect();
                    assert!(!well_cues_hold(s, phase, &none));
                    let res = cues
                        .iter()
                        .find(|c| c.get("kind").and_then(Json::as_str) == Some("result"))
                        .unwrap();
                    assert!(!well_cues_hold(
                        s,
                        phase,
                        &[cues.clone(), vec![res.clone()]].concat()
                    ));
                }
            }
        }
        assert!(checked > 50, "{checked} figures changed");
    }

    #[test]
    fn sprint_gives_no_cues_so_any_cue_is_a_gateways_own() {
        let g = SkillSprint::default();
        let played = heat(&g, "sprint", 5);
        assert!(played.len() >= 8);
        for (phase, s, cues) in &played {
            assert!(cues.is_empty(), "{phase}: {cues:?}");
            assert!(<SkillSprint as Port>::cues_hold(s, phase, cues));
            let odd = Cue::new("result", 0, 100).amount(3).to_json();
            assert!(!<SkillSprint as Port>::cues_hold(s, phase, &[odd]));
        }
    }
}
