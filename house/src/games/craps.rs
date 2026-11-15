//! Craps, the Adit's Ridge (`docs/design/CASINO-GAMES.md`, entry 6; `docs/build/par/ridge.md`): a
//! round of many steps on the EDGE engine's rules (`mine_edge_rules::craps`). A book is the bets the
//! player sets before the round's first roll; every roll is the player's own (`houseAct` with
//! [`ROLL`]), drawn from the seed of the view after the choice's block; bets stay up across rolls
//! until each is decided, and the round settles once every bet is.
//!
//! - **The round's state** is what it has shown: one byte per event, in order. A roll is its two
//!   dice as `6 (a - 1) + (b - 1)`, 0 to 35; a take-down of bet `i` is [`TAKE`]` + i`; odds behind
//!   bet `i` are [`ODDS`]` + i`. No future roll is in it: each roll is drawn at its own step.
//!   Everything else (the puck, each bet's own point, odds, fate and return) is replayed from the
//!   book and the events by the engine's rules ([`replay`]). A settled record's outcome is the
//!   events with [`SETTLE`] after them.
//! - **The table**: every round starts on a come-out roll with the puck off; the puck then moves by
//!   the engine's rule, whatever is bet. Pass Line and Don't Pass work from the first roll. Come and
//!   Don't Come wait at the near edge while the puck is off and work from the first roll made with
//!   it on: a lamp that walks to its level. YES (the engine's Place to Win), NO (Place to Lose) and
//!   the Hard ways work on every roll until decided; YES and NO are on the six point levels. The
//!   Field and the one-roll bets (Two, Three, Seven, Eleven, Twelve) are decided by the first roll.
//! - **Choices** between rolls: [`ROLL`]; [`TAKE`]` + i`, a YES, NO or Hard way that is up, or a
//!   Come or Don't Come still waiting, comes down whole; [`ODDS`]` + i`, odds equal to the
//!   contract's stake (the engine's 1x) behind a line contract with its own point, once, added to
//!   the round's stake. A line contract that is working cannot be taken down.
//! - **C, exactly, per working roll** (CASINO-SPEC G17, G18): each roll's step credits, on what was
//!   at risk on that roll, a line contract's whole C on its first working roll (the engine's par
//!   row over its life: it can no longer come down), a YES, NO or Hard way's one-roll C on every
//!   roll it works, a one-roll bet's C on its roll, and nothing on odds. A take-down before a roll
//!   is never charged for that roll: C is credited for a roll only once the roll is drawn. So the
//!   roll that decides the last bet leaves the round open for one more step, [`SETTLE`], which the
//!   game's timeout rule makes for the player at once, and which returns every bet.
//! - **The worst case** reserved at acceptance: the stake and 1x odds on every line contract, and
//!   every bet's best win, odds included, summed.

use crate::draw::Draws;
use crate::games::{Bet, CRAPS};
use crate::rules::{Charge, Entry, Game, Step, Timeout, Worst};
use mine_edge_rules::craps::{self as engine, Bet as E, Kind};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The bet ids.
pub mod k {
    /// Pass Line: even money, priced over its life; odds behind it at 2:1, 3:2 or 6:5.
    pub const PASS: u64 = 0;
    /// Don't Pass: even money, 12 a push on the come-out; lay odds behind it.
    pub const DONT_PASS: u64 = 1;
    /// Come: a Pass Line bet that waits for the puck.
    pub const COME: u64 = 2;
    /// Don't Come: a Don't Pass bet that waits for the puck.
    pub const DONT_COME: u64 = 3;
    /// The Field: one roll; 3, 4, 9, 10, 11 even money, 2 and 12 two to one.
    pub const FIELD: u64 = 4;
    /// YES on 4, 5, 6, 8, 9, 10: that total before a 7 (the engine's Place to Win), 5 to 10.
    pub const YES: u64 = 5;
    /// NO on 4, 5, 6, 8, 9, 10: a 7 before that total (Place to Lose), 11 to 16.
    pub const NO: u64 = 11;
    /// The Hard ways 4, 6, 8, 10: the double before an easy way or a 7, 17 to 20.
    pub const HARD: u64 = 17;
    /// Two, one roll, 30:1.
    pub const TWO: u64 = 21;
    /// Three, one roll, 15:1.
    pub const THREE: u64 = 22;
    /// Seven, one roll, 4:1.
    pub const SEVEN: u64 = 23;
    /// Eleven, one roll, 15:1.
    pub const ELEVEN: u64 = 24;
    /// Twelve, one roll, 30:1.
    pub const TWELVE: u64 = 25;
    /// How many there are.
    pub const COUNT: u64 = 26;
}

/// A choice: roll the dice.
pub const ROLL: u8 = 0;
/// A choice: take down bet `i` of the book, `TAKE + i`.
pub const TAKE: u8 = 0x40;
/// A choice: odds behind bet `i` of the book, `ODDS + i`.
pub const ODDS: u8 = 0x80;
/// The last step, once every bet is decided: the round settles. The timeout rule makes it.
pub const SETTLE: u8 = 0xFF;

/// The point totals, in order of the YES, NO bet ids.
pub const POINTS: [u8; 6] = engine::POINTS;
/// The hard totals, in order of the Hard bet ids.
pub const HARDS: [u8; 4] = engine::HARD_TOTALS;

/// The engine's bet a bet id names.
pub fn bet_of(kind: u64) -> Option<E> {
    Some(match kind {
        k::PASS => E::Pass,
        k::DONT_PASS => E::DontPass,
        k::COME => E::Come,
        k::DONT_COME => E::DontCome,
        k::FIELD => E::Field,
        5..=10 => E::Win(POINTS[(kind - k::YES) as usize]),
        11..=16 => E::Lose(POINTS[(kind - k::NO) as usize]),
        17..=20 => E::Hard(HARDS[(kind - k::HARD) as usize]),
        k::TWO => E::Two,
        k::THREE => E::Three,
        k::SEVEN => E::Seven,
        k::ELEVEN => E::Eleven,
        k::TWELVE => E::Twelve,
        _ => return None,
    })
}

/// A bet's label and short name on the ridge.
fn names(b: E) -> (String, String) {
    match b {
        E::Pass => ("Pass Line".into(), "pass".into()),
        E::DontPass => ("Don't Pass".into(), "dont".into()),
        E::Come => ("Come".into(), "come".into()),
        E::DontCome => ("Don't Come".into(), "dontcome".into()),
        E::Field => ("Field".into(), "field".into()),
        E::Win(n) => (format!("YES {n}: {n} before a 7"), format!("y{n}")),
        E::Lose(n) => (format!("NO {n}: a 7 before {n}"), format!("n{n}")),
        E::Hard(n) => (
            format!(
                "Hard {n}: {} and {} before a 7 or an easy {n}",
                n / 2,
                n / 2
            ),
            format!("h{n}"),
        ),
        E::Two => ("Two, next roll".into(), "two".into()),
        E::Three => ("Three, next roll".into(), "three".into()),
        E::Seven => ("Seven, next roll".into(), "seven".into()),
        E::Eleven => ("Eleven, next roll".into(), "eleven".into()),
        E::Twelve => ("Twelve, next roll".into(), "twelve".into()),
        E::Craps | E::Ce => (b.label(), b.target_id()),
    }
}

/// The most odds can win per unit of the contract's stake: 2:1 on 4 and 10 behind the light
/// side, 5:6 on 6 and 8 behind the dark side.
fn best_odds(dark: bool) -> (u128, u128) {
    if dark {
        (5, 6)
    } else {
        (2, 1)
    }
}

/// The most a bet of `stake` can win, odds included, rounded down as it is paid.
pub fn best_win(b: E, stake: u128) -> Option<u128> {
    let (n, d) = b.best_ratio();
    let mut p = stake.checked_mul(n)? / d;
    if b.line() {
        let (n, d) = best_odds(b.dark());
        p = p.checked_add(stake.checked_mul(n)? / d)?;
    }
    Some(p)
}

/// A YES, NO or Hard way's C for one roll it works, per unit: minus its mean net on a roll, each
/// roll that decides nothing returning the stake to stand again. `ways` of its own total (the
/// double alone for a Hard way), `against` the ways it loses on.
pub fn per_roll(b: E) -> Option<Frac> {
    let ways = |t: u8| u128::from(6 - (7i16 - i16::from(t)).unsigned_abs() as u8);
    let (win, lose) = match b {
        E::Win(t) => (ways(t), 6),
        E::Lose(t) => (6, ways(t)),
        // The double wins; the easy ways and the 7 lose.
        E::Hard(t) => (1, ways(t) - 1 + 6),
        _ => return None,
    };
    let (n, d) = b.ratio(0);
    // Per roll, over 36: win × n/d − lose, negated: (lose·d − win·n) / (36 d).
    let num = lose * d - win * n;
    let den = 36 * d;
    let g = gcd(num, den);
    Some(Frac {
        num: num / g,
        den: den / g,
    })
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// A bet's C over its life per unit: the engine's par row.
pub fn life(b: E) -> Frac {
    engine::law(engine::law_row(b))
        .expect("every Ridge bet has its engine row")
        .edge
}

/// What the C credited for one roll a bet works on is, per unit of its stake: the whole life's
/// for a line contract on its first working roll and for a one-roll bet, the one-roll figure for
/// a YES, NO or Hard way.
fn roll_edge(b: E, first: bool) -> Option<Frac> {
    if b.line() || !b.multi() {
        first.then(|| life(b))
    } else {
        per_roll(b)
    }
}

/// Where one bet of the book stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// A Come or Don't Come at the near edge, waiting for the puck: not working.
    Waiting,
    /// Up and working.
    Up,
    /// Won: its return is stake, odds and profit.
    Won,
    /// Lost.
    Lost,
    /// Pushed: stake and odds back.
    Push,
    /// Taken down whole.
    Down,
}

impl Fate {
    /// Whether it is decided: it will not move again.
    pub fn decided(self) -> bool {
        !matches!(self, Fate::Waiting | Fate::Up)
    }
}

/// One bet of the book on the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lamp {
    /// The engine's wager: the bet, its stake, the odds behind it, its own point.
    pub wager: engine::Wager,
    /// Where it stands.
    pub fate: Fate,
    /// What it returns, the stake included, once decided.
    pub back: u128,
    /// The rolls it has worked.
    pub rolls: u32,
    /// What the last roll did to it, if it worked it.
    pub last: Option<Kind>,
}

/// The round on the table, replayed from its book and events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// The book's bets, in its order.
    pub lamps: Vec<Lamp>,
    /// The puck: the table's point, or off.
    pub puck: Option<u8>,
    /// The rolls so far.
    pub rolls: Vec<[u8; 2]>,
    /// C credited for the last event (a roll's charges; nothing for a choice).
    pub charges: Vec<Charge>,
    /// Every event so far.
    pub events: Vec<u8>,
}

/// The dice a roll's byte names.
pub fn dice_of(byte: u8) -> Option<[u8; 2]> {
    (byte < 36).then(|| [byte / 6 + 1, byte % 6 + 1])
}

impl Table {
    /// A new round's table: the book's bets, nothing rolled, the puck off.
    pub fn new(bets: &[Bet]) -> Option<Table> {
        let lamps = bets
            .iter()
            .map(|b| {
                let bet = bet_of(b.kind)?;
                Some(Lamp {
                    wager: engine::Wager {
                        bet,
                        stake: b.amount,
                        odds: 0,
                        point: None,
                    },
                    fate: if matches!(bet, E::Come | E::DontCome) {
                        Fate::Waiting
                    } else {
                        Fate::Up
                    },
                    back: 0,
                    rolls: 0,
                    last: None,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Table {
            lamps,
            puck: None,
            rolls: Vec::new(),
            charges: Vec::new(),
            events: Vec::new(),
        })
    }

    /// Whether every bet is decided: the round waits only for [`SETTLE`].
    pub fn done(&self) -> bool {
        self.lamps.iter().all(|l| l.fate.decided())
    }

    /// What a choice adds to the stake, or why it is not allowed now.
    pub fn allows(&self, choice: u8) -> Result<u128, &'static str> {
        let lamp = |i: u8| self.lamps.get(usize::from(i)).ok_or("house/not-now");
        match choice {
            ROLL if !self.done() => Ok(0),
            SETTLE if self.done() => Ok(0),
            c if (TAKE..ODDS).contains(&c) => {
                let l = lamp(c - TAKE)?;
                let removable = match (l.fate, l.wager.bet) {
                    (Fate::Waiting, _) => true,
                    (Fate::Up, E::Win(_) | E::Lose(_) | E::Hard(_)) => true,
                    _ => false,
                };
                if removable {
                    Ok(0)
                } else {
                    Err("house/not-now")
                }
            }
            c if (ODDS..SETTLE).contains(&c) => {
                let l = lamp(c - ODDS)?;
                if l.fate == Fate::Up
                    && l.wager.bet.line()
                    && l.wager.point.is_some()
                    && l.wager.odds == 0
                {
                    Ok(l.wager.stake)
                } else {
                    Err("house/not-now")
                }
            }
            _ => Err("house/not-now"),
        }
    }

    /// Applies one event; `None` if it is not one the table allows now.
    pub fn apply(&mut self, event: u8) -> Option<()> {
        self.charges.clear();
        if let Some(dice) = dice_of(event) {
            self.allows(ROLL).ok()?;
            self.roll(dice)?;
        } else {
            self.allows(event).ok()?;
            match event {
                c if (TAKE..ODDS).contains(&c) => {
                    let l = &mut self.lamps[usize::from(c - TAKE)];
                    l.fate = Fate::Down;
                    l.back = l.wager.stake.checked_add(l.wager.odds)?;
                    l.last = None;
                }
                c if (ODDS..SETTLE).contains(&c) => {
                    let l = &mut self.lamps[usize::from(c - ODDS)];
                    l.wager.odds = l.wager.stake;
                }
                _ => return None,
            }
        }
        self.events.push(event);
        Some(())
    }

    /// One roll, by the engine's rules, with the C of what was at risk on it.
    fn roll(&mut self, dice: [u8; 2]) -> Option<()> {
        let puck = self.puck;
        for l in &mut self.lamps {
            l.last = None;
            // A waiting Come walks to the table the moment a roll is made with the puck on.
            if l.fate == Fate::Waiting && puck.is_some() {
                l.fate = Fate::Up;
            }
        }
        let working: Vec<usize> = (0..self.lamps.len())
            .filter(|i| self.lamps[*i].fate == Fate::Up)
            .collect();
        let wagers: Vec<engine::Wager> = working.iter().map(|i| self.lamps[*i].wager).collect();
        let (next, _, out) = engine::roll(puck, &wagers, dice, |_| false)?;
        for (i, s) in working.iter().zip(out) {
            let l = &mut self.lamps[*i];
            if let Some(edge) = roll_edge(l.wager.bet, l.rolls == 0) {
                self.charges.push(Charge {
                    amount: l.wager.stake,
                    edge,
                });
            }
            l.rolls += 1;
            l.last = Some(s.kind);
            match s.kind {
                Kind::Win => {
                    l.fate = Fate::Won;
                    l.back = s.gross;
                }
                Kind::Loss => {
                    l.fate = Fate::Lost;
                    l.back = 0;
                }
                Kind::Push => {
                    l.fate = Fate::Push;
                    l.back = s.gross;
                }
                Kind::Travel => l.wager.point = Some(dice[0] + dice[1]),
                Kind::Unresolved | Kind::Off => {}
            }
        }
        self.puck = next;
        self.rolls.push(dice);
        Some(())
    }

    /// Each bet's return, the stake included: once every bet is decided.
    pub fn returns(&self) -> Option<Vec<u128>> {
        self.done()
            .then(|| self.lamps.iter().map(|l| l.back).collect())
    }
}

/// The table a book and its events come to, every event checked by the rules. `None` if the book
/// or any event is not one the round could have taken.
pub fn replay(bets: &[Bet], events: &[u8]) -> Option<Table> {
    let mut t = Table::new(bets)?;
    for e in events {
        t.apply(*e)?;
    }
    Some(t)
}

/// The game.
pub struct Craps;

impl Craps {
    fn step_of(t: Table) -> Option<Step> {
        Some(Step::Open {
            charges: t.charges.clone(),
            shown: t.events,
        })
    }
}

impl Game for Craps {
    fn id(&self) -> GameId {
        CRAPS
    }

    fn name(&self) -> &'static str {
        "craps"
    }

    fn catalogue(&self) -> Vec<Entry> {
        (0..k::COUNT)
            .map(|kind| {
                let b = bet_of(kind).expect("every id names a bet");
                let (label, mnemonic) = names(b);
                let (n, d) = b.best_ratio();
                // The most a unit can win, odds included, rounded up: the largest stake of a bet is
                // the headroom over it.
                let unit = 1_000_000u128;
                let pays = best_win(b, unit).expect("small").div_ceil(unit);
                Entry {
                    kind,
                    label,
                    mnemonic,
                    wager: engine::law_row(b),
                    pays,
                    ratio: Some((n, d)),
                    half_on_tie: false,
                    edge: life(b),
                    removable: matches!(
                        b,
                        E::Come | E::DontCome | E::Win(_) | E::Lose(_) | E::Hard(_)
                    ),
                }
            })
            .collect()
    }

    /// The stake and 1x odds on every line contract; every bet's best win, odds included, summed.
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let mut most_stake = 0u128;
        let mut max_profit = 0u128;
        for b in bets {
            let e = bet_of(b.kind)?;
            most_stake = most_stake.checked_add(b.amount)?;
            if e.line() {
                most_stake = most_stake.checked_add(b.amount)?;
            }
            max_profit = max_profit.checked_add(best_win(e, b.amount)?)?;
        }
        Some(Worst {
            most_stake,
            max_profit,
        })
    }

    /// Nothing at acceptance: each roll's C is credited with the roll.
    fn charges(&self, _bets: &[Bet]) -> Vec<Charge> {
        Vec::new()
    }

    /// The come-out roll, the player's first.
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let mut t = Table::new(bets)?;
        t.apply(draws.int(36) as u8)?;
        Self::step_of(t)
    }

    fn raise(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
    ) -> Result<u128, &'static str> {
        replay(bets, shown).ok_or("house/not-now")?.allows(choice)
    }

    fn act(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
        draws: &mut Draws,
    ) -> Option<Step> {
        let mut t = replay(bets, shown)?;
        if choice == SETTLE {
            let returns = t.returns()?;
            let mut outcome = t.events;
            outcome.push(SETTLE);
            return Some(Step::Done { outcome, returns });
        }
        let event = if choice == ROLL {
            draws.int(36) as u8
        } else {
            choice
        };
        t.apply(event)?;
        // A take-down that leaves nothing up settles at once: no roll is waiting to be charged.
        if event >= 36 && t.done() {
            let returns = t.returns()?;
            let mut outcome = t.events;
            outcome.push(SETTLE);
            return Some(Step::Done { outcome, returns });
        }
        Self::step_of(t)
    }

    /// The timeout rule's clock: a millisecond, so that a round whose bets are all decided settles
    /// in the next block. A round with a bet up waits for the player however long.
    fn decision_ms(&self) -> u64 {
        1
    }

    fn timeout(&self, bets: &[Bet], shown: &[u8]) -> Timeout {
        match replay(bets, shown) {
            Some(t) if t.done() => Timeout::Choose(SETTLE),
            _ => Timeout::Wait,
        }
    }

    /// A settled round's outcome is its events then [`SETTLE`]: the book replayed on them.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (last, events) = outcome.split_last()?;
        if *last != SETTLE {
            return None;
        }
        replay(bets, events)?.returns()
    }
}
