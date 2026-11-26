//! The table layer's parameters, its refusals and what it reports.
use crate::entropy::LinkRefusal;
use crate::games::{Timing, SKILL_ROULETTE};
use crate::seating::SeatingRules;
use mine_core::{hex, Hash, Json};
use mine_kernel::{AccountId, GameId, Lobby};

/// One tier's rules. The index of a tier is the kernel's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierRules {
    /// The time between two ticks of the tier's lobby; zero at the lowest tier, which has none.
    pub tick_ms: i64,
    /// Legacy flag retained for wire/JSON compatibility. Active rounds always deliver directly
    /// from the `view + 1` threshold BLS VRF seed and never stall on `HashDelay`.
    pub delay: bool,
    /// How long each part of a round lasts.
    pub timing: Timing,
    /// The games the tier plays, one a tick, in order.
    pub rotation: Vec<GameId>,
}

/// Every number the table layer uses. Those the design tags [H] are hypotheses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    /// The chain's identity, bound into each poker hand's transcript (POKER-HEADSUP §4.4). The
    /// node sets it from the genesis it builds; it is not a rule, so it is not in `to_json`.
    pub chain_id: Hash,
    /// The tiers, lowest first.
    pub tiers: Vec<TierRules>,
    /// How a tick's entrants become tables.
    pub seating: SeatingRules,
    /// The opening window: how long after betting closes a seat may send its link. 0.75 s [H].
    pub window_ms: i64,
    /// The fewest blocks after the close block the window stays open for, however far the
    /// table's clock has moved: three, the blocks 0.75 s spans at the chain's 0.2 s a block. A
    /// view nobody led moves the clock and makes no block, so without this it can use the
    /// window up before any seat had a block to open in.
    pub window_blocks: u64,
    /// Ticks a buy-in waits through before it is released: three.
    pub release_after: u32,
    /// Seats at a table of the lowest tier: eight.
    pub lowest_seats: usize,
    /// The lowest tier has no tick. A buy-in there is released after `release_after` of these.
    pub lowest_wait_ms: i64,
    /// The table clock moves at most this far in one block, so a stalled chain pauses every heat.
    pub max_step_ms: i64,
    /// Missed openings after which a seat sits idle for the rest of the heat: two.
    pub idle_after: u32,
    /// The lowest buy-in in the smallest unit: a rating is counted in these.
    pub unit: u128,
    /// Whether the chain buys in and plays house seats itself (GDD decisions 62 and 64), from the
    /// project bots' keys, at every tier's public lobby.
    pub house_seats: bool,
    /// Whether every public table keeps its game's minimum of house seats (GDD section 7,
    /// decision 62), whatever its seats bought in with: at the lowest tier a table of people
    /// who did not use a grant's bound MINE, and every table of a batched tier. On, a table of a
    /// game whose minimum is four seats four people and four house seats; off, only a table
    /// kept waiting for a grant's bound MINE has house seats.
    pub house_floor: bool,
}

impl Rules {
    /// The rules as the design settles them (GDD sections 5, 10.5 and 11), for a ladder whose
    /// lowest buy-in is `unit`.
    pub fn settled(unit: u128) -> Rules {
        let quick = Timing {
            act_ms: 9_000,
            show_ms: 3_000,
            pay_ms: 1_250,
        };
        let slow = Timing {
            act_ms: 9_000,
            show_ms: 4_250,
            pay_ms: 1_250,
        };
        let tier = |tick_ms, delay, timing| TierRules {
            tick_ms,
            delay,
            timing,
            rotation: vec![SKILL_ROULETTE],
        };
        Rules {
            chain_id: [0; 32],
            tiers: vec![
                tier(0, false, quick),
                tier(60_000, false, quick),
                tier(120_000, false, slow),
                tier(300_000, false, slow),
            ],
            // A batched table seats between six and ten, and never more than its game plays:
            // eight at the eight-seat games, six at the six-seat RAKE games, ten at ten-seat
            // Hold'em (D-420; `Tables::seating_for`).
            seating: SeatingRules {
                min_seats: 6,
                max_seats: 10,
                band_from: 12,
            },
            window_ms: 750,
            window_blocks: 3,
            release_after: 3,
            lowest_seats: 8,
            lowest_wait_ms: 60_000,
            max_step_ms: 1_000,
            idle_after: 2,
            unit,
            house_seats: true,
            house_floor: true,
        }
    }

    /// The rules as JSON, for the chain's description.
    pub fn to_json(&self) -> Json {
        let tiers = self.tiers.iter().map(|t| {
            Json::obj([
                ("tickMs", Json::Int(t.tick_ms)),
                ("delay", Json::Bool(t.delay)),
                ("betMs", Json::Int(t.timing.act_ms)),
                ("wheelMs", Json::Int(t.timing.show_ms)),
                ("payMs", Json::Int(t.timing.pay_ms)),
                ("rotation", Json::arr(t.rotation.iter().map(|g| g.0))),
            ])
        });
        Json::obj([
            ("tiers", Json::Arr(tiers.collect())),
            ("minSeats", Json::from(self.seating.min_seats)),
            ("maxSeats", Json::from(self.seating.max_seats)),
            ("bandFrom", Json::from(self.seating.band_from)),
            ("windowMs", Json::Int(self.window_ms)),
            ("windowBlocks", Json::Int(self.window_blocks as i64)),
            ("releaseAfterTicks", Json::from(self.release_after)),
            ("lowestSeats", Json::from(self.lowest_seats)),
            ("lowestWaitMs", Json::Int(self.lowest_wait_ms)),
            ("maxStepMs", Json::Int(self.max_step_ms)),
            ("idleAfterMisses", Json::from(self.idle_after)),
            ("unit", Json::from(self.unit.to_string())),
            ("houseSeats", Json::Bool(self.house_seats)),
            ("houseFloor", Json::Bool(self.house_floor)),
        ])
    }
}

/// Why the table layer refused something a seat sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No table has this number, or its heat is over.
    NoSuchTable,
    /// The signer has no seat at the table.
    NotSeated,
    /// The seat missed two openings and sits idle for the rest of the heat.
    SeatIdle,
    /// The table is not taking this now: betting is closed, or no opening window is open.
    Closed,
    /// The sequence number is not above the seat's last one.
    StaleSequence,
    /// The action is not well formed.
    BadAction,
    /// The game refused the action; its reason is carried as text.
    Game(String),
    /// The opening is for another round than the one that is open.
    WrongRound,
    /// The seat has already opened this round.
    AlreadyOpened,
    /// The link does not open the seat's chain.
    Link(LinkRefusal),
    /// The delay's result is not for a round that waits for one, or does not check.
    BadDelay,
    /// The phase is sealed: it takes a seal, not an action.
    Sealed,
    /// What was revealed is not what the seat sealed.
    BadSeal,
}

impl Refusal {
    /// A stable code for the chain's description.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NoSuchTable => "table/no-such-table",
            Refusal::NotSeated => "table/not-seated",
            Refusal::SeatIdle => "table/seat-idle",
            Refusal::Closed => "table/closed",
            Refusal::StaleSequence => "table/stale-sequence",
            Refusal::BadAction => "table/bad-action",
            Refusal::Game(_) => "table/game-refused",
            Refusal::WrongRound => "table/wrong-round",
            Refusal::AlreadyOpened => "table/already-opened",
            Refusal::Link(LinkRefusal::OutOfOrder) => "table/link-out-of-order",
            Refusal::Link(LinkRefusal::NotOfTheChain) => "table/link-not-of-the-chain",
            Refusal::BadDelay => "table/bad-delay",
            Refusal::Sealed => "table/sealed",
            Refusal::BadSeal => "table/bad-seal",
        }
    }

    /// Every code with what it means, for the chain's description.
    pub fn all() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "table/no-such-table",
                "No table has this number, or its heat is over.",
            ),
            ("table/not-seated", "The signer has no seat at the table."),
            (
                "table/seat-idle",
                "The seat missed two openings and sits idle for the rest of the heat.",
            ),
            ("table/closed", "The table is not taking this now."),
            (
                "table/stale-sequence",
                "The sequence number is not above the seat's last one.",
            ),
            ("table/bad-action", "The action is not well formed."),
            ("table/game-refused", "The game refused the action."),
            (
                "table/wrong-round",
                "The opening is for another round than the one that is open.",
            ),
            (
                "table/already-opened",
                "The seat has already opened this round.",
            ),
            (
                "table/link-out-of-order",
                "The link's number is not after the last one the seat opened.",
            ),
            (
                "table/link-not-of-the-chain",
                "The link does not hash back to what the seat committed.",
            ),
            (
                "table/bad-delay",
                "The delay's result is not wanted or does not check.",
            ),
            (
                "table/sealed",
                "The phase is sealed: send a seal of the actions, and the actions after it ends.",
            ),
            (
                "table/bad-seal",
                "What was revealed is not what the seat sealed.",
            ),
        ]
    }
}

/// Why a table's buy-ins were handed back or a pool was paid by the standings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// The game broke its contract (invariant 8).
    Game,
    /// The kernel refused the table layer's division. The table layer is at fault, and every
    /// buy-in goes back.
    Division,
}

/// Something the table layer did in a block. The gateway streams these and the block commits to
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A table was seated and its heat began.
    Seated {
        /// The table.
        table: u64,
        /// Where its seats came from.
        lobby: Lobby,
        /// The game.
        game: GameId,
        /// The keys, in seat order.
        seats: Vec<AccountId>,
        /// For a batched tier: the tick it was seated on.
        tick: Option<u64>,
    },
    /// Something the heat engine reported, as the engine's own JSON.
    Heat {
        /// The table.
        table: u64,
        /// The engine's event.
        what: Json,
    },
    /// A seat opened its link for a round.
    Opened {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The seat.
        seat: usize,
    },
    /// The opening window closed without a seat's link.
    Missed {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The seat.
        seat: usize,
        /// How many openings the seat has now missed in this heat.
        misses: u32,
    },
    /// A round's value is known and waits for the delay.
    DelayWanted {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The value to put through the delay.
        input: Hash,
    },
    /// A round got its seed.
    RoundSeed {
        /// The table.
        table: u64,
        /// The round.
        round: u32,
        /// The seed the engine was given.
        seed: Hash,
        /// Each seat's link, or none where it was missing.
        links: Vec<Option<Hash>>,
    },
    /// A heat ended and its pool was divided.
    Settled {
        /// The table.
        table: u64,
        /// The engine's scores.
        scores: Vec<i64>,
        /// What missed openings took from each seat's score.
        penalties: Vec<i64>,
        /// What each seat is paid.
        split: Vec<u128>,
        /// The hash of the heat's log.
        log_hash: Hash,
    },
    /// A heat ended in a fault.
    Faulted {
        /// The table.
        table: u64,
        /// What kind.
        kind: FaultKind,
        /// The division by the standings at the last completed round, or none if every buy-in
        /// goes back.
        standings: Option<Vec<u128>>,
    },
    /// The kernel no longer holds the table: it returned the buy-ins by its own rule.
    Returned {
        /// The table.
        table: u64,
    },
    /// A tick froze its entrants and waits for the chain's seed.
    Tick {
        /// The tier.
        tier: u8,
        /// The tick's number.
        tick: u64,
        /// How many entered.
        entrants: usize,
    },
    /// Entrants no table had room for wait for the next tick.
    Rolled {
        /// The lobby.
        lobby: Lobby,
        /// How many.
        count: usize,
    },
    /// A buy-in was released: it waited too long without a seat.
    Released {
        /// The lobby.
        lobby: Lobby,
        /// The key.
        key: AccountId,
    },
}

fn key_json(key: &AccountId) -> Json {
    Json::from(hex(&key.0))
}

fn lobby_json(lobby: &Lobby) -> Json {
    Json::obj([
        ("tier", Json::from(lobby.tier as u32)),
        ("room", Json::from(lobby.room.to_string())),
    ])
}

fn amounts(list: &[u128]) -> Json {
    Json::arr(list.iter().map(|a| a.to_string()))
}

impl Event {
    /// The table the event belongs to, if it belongs to one.
    pub fn table(&self) -> Option<u64> {
        match self {
            Event::Seated { table, .. }
            | Event::Heat { table, .. }
            | Event::Opened { table, .. }
            | Event::Missed { table, .. }
            | Event::DelayWanted { table, .. }
            | Event::RoundSeed { table, .. }
            | Event::Settled { table, .. }
            | Event::Faulted { table, .. }
            | Event::Returned { table } => Some(*table),
            Event::Tick { .. } | Event::Rolled { .. } | Event::Released { .. } => None,
        }
    }

    /// The event as JSON. `t` names its kind.
    pub fn to_json(&self) -> Json {
        let links = |links: &[Option<Hash>]| {
            Json::Arr(
                links
                    .iter()
                    .map(|l| l.map(|l| Json::from(hex(&l))).unwrap_or(Json::Null))
                    .collect(),
            )
        };
        match self {
            Event::Seated {
                table,
                lobby,
                game,
                seats,
                tick,
            } => Json::obj([
                ("t", Json::from("seated")),
                ("table", Json::from(table.to_string())),
                ("lobby", lobby_json(lobby)),
                ("game", Json::from(game.0)),
                ("seats", Json::Arr(seats.iter().map(key_json).collect())),
                (
                    "tick",
                    tick.map(|t| Json::from(t.to_string()))
                        .unwrap_or(Json::Null),
                ),
            ]),
            Event::Heat { table, what } => Json::obj([
                ("t", Json::from("heat")),
                ("table", Json::from(table.to_string())),
                ("what", what.clone()),
            ]),
            Event::Opened { table, round, seat } => Json::obj([
                ("t", Json::from("opened")),
                ("table", Json::from(table.to_string())),
                ("round", Json::from(*round)),
                ("seat", Json::from(*seat)),
            ]),
            Event::Missed {
                table,
                round,
                seat,
                misses,
            } => Json::obj([
                ("t", Json::from("missed")),
                ("table", Json::from(table.to_string())),
                ("round", Json::from(*round)),
                ("seat", Json::from(*seat)),
                ("misses", Json::from(*misses)),
            ]),
            Event::DelayWanted {
                table,
                round,
                input,
            } => Json::obj([
                ("t", Json::from("delayWanted")),
                ("table", Json::from(table.to_string())),
                ("round", Json::from(*round)),
                ("input", Json::from(hex(input))),
            ]),
            Event::RoundSeed {
                table,
                round,
                seed,
                links: l,
            } => Json::obj([
                ("t", Json::from("roundSeed")),
                ("table", Json::from(table.to_string())),
                ("round", Json::from(*round)),
                ("seed", Json::from(hex(seed))),
                ("links", links(l)),
            ]),
            Event::Settled {
                table,
                scores,
                penalties,
                split,
                log_hash,
            } => Json::obj([
                ("t", Json::from("settled")),
                ("table", Json::from(table.to_string())),
                ("scores", Json::arr(scores.iter().copied())),
                ("penalties", Json::arr(penalties.iter().copied())),
                ("split", amounts(split)),
                ("logHash", Json::from(hex(log_hash))),
            ]),
            Event::Faulted {
                table,
                kind,
                standings,
            } => Json::obj([
                ("t", Json::from("faulted")),
                ("table", Json::from(table.to_string())),
                (
                    "kind",
                    Json::from(if *kind == FaultKind::Game {
                        "game"
                    } else {
                        "division"
                    }),
                ),
                (
                    "standings",
                    standings.as_ref().map(|s| amounts(s)).unwrap_or(Json::Null),
                ),
            ]),
            Event::Returned { table } => Json::obj([
                ("t", Json::from("returned")),
                ("table", Json::from(table.to_string())),
            ]),
            Event::Tick {
                tier,
                tick,
                entrants,
            } => Json::obj([
                ("t", Json::from("tick")),
                ("tier", Json::from(*tier as u32)),
                ("tick", Json::from(tick.to_string())),
                ("entrants", Json::from(*entrants)),
            ]),
            Event::Rolled { lobby, count } => Json::obj([
                ("t", Json::from("rolled")),
                ("lobby", lobby_json(lobby)),
                ("count", Json::from(*count)),
            ]),
            Event::Released { lobby, key } => Json::obj([
                ("t", Json::from("released")),
                ("lobby", lobby_json(lobby)),
                ("key", key_json(key)),
            ]),
        }
    }
}
