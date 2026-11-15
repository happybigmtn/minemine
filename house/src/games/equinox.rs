//! Coin flip, the Adit's Equinox (`docs/design/CASINO-GAMES.md`, entry 4; `docs/build/par/equinox.md`):
//! a round of many flips. A stone disc stands on its edge, one face DAY and one face NIGHT; each
//! flip is drawn at the step that shows it (`Draws::int(2)`: 0 DAY, 1 NIGHT), with equal chance.
//!
//! - **The ladder.** Rung `k` (1 to [`TOP`]) is worth `m_k` = 1.96^k to the hundredth, rounded
//!   down ([`HUNDREDTHS`]): ×1.96, ×3.84, ×7.52 … ×836.68. A stake reaches rung `k` by `k` flips of
//!   its face in a row, with chance `1 / 2^k`.
//! - **Bets**: DAY to rung `k` is bet id `k`, NIGHT to rung `k` is bet id `10 + k`. Each rides by
//!   itself on its face until it reaches its rung or loses. Its C per unit, credited at
//!   acceptance, is exactly `1 − m_k / 2^k`: 2% at rung 1, 18.29% at rung 10.
//! - **Let it ride.** When a flip brings a bet to its rung and the rung is below the top, the round
//!   waits for the player ([`DECISION_MS`]): TAKE (0) keeps what the bets reached; RIDE DAY (1) or
//!   RIDE NIGHT (2) puts the whole of every bet just reached on the next flip, on the face named,
//!   one rung higher. A ride from rung `j` costs exactly `m_j − m_{j+1} / 2` per unit staked (about
//!   2% of what rides), credited when the ride is taken, before its flip is drawn; the flip then
//!   comes at once ([`FLIP`], the timeout rule's, a millisecond later). A choice not made in time
//!   is TAKE. A bet at the top is taken there.
//!
//! So every way of playing a bet, by itself or ridden by hand, costs its exact expected cost: the
//! C credited equals what the house expects to keep, path by path (`tests/par_equinox.rs` solves
//! the best and the worst policy exactly and finds both equal to the stake).
//!
//! The mechanics are bitino's `coin_flip` (a side, a flip); the ladder, the ride and every payout
//! are ours. What the round has shown is its only state: one byte a flip (0 DAY, 1 NIGHT), one a
//! choice ([`TAKE_MARK`] + choice); a settled round's outcome is that, then [`END`].

use crate::draw::Draws;
use crate::games::{Bet, EQUINOX};
use crate::rules::{Charge, Entry, Game, Step, Timeout, Worst};
use mine_edge_rules::law::Frac;
use mine_kernel::GameId;

/// The top rung: ×836.68, the last within 1,000 times the stake.
pub const TOP: u8 = 10;

/// What rung `k` is worth in hundredths of the stake, `HUNDREDTHS[k - 1]`: `⌊196^k / 100^(k-1)⌋`
/// (`tests/par_equinox.rs` works it out again).
pub const HUNDREDTHS: [u128; TOP as usize] =
    [196, 384, 752, 1475, 2892, 5669, 11112, 21779, 42687, 83668];

/// The two faces.
pub const DAY: u8 = 0;
/// See [`DAY`].
pub const NIGHT: u8 = 1;

/// NIGHT to rung `k` is bet id `NIGHT_BASE + k`.
pub const NIGHT_BASE: u64 = 10;

/// A choice: keep what the bets reached.
pub const TAKE: u8 = 0;
/// A choice: ride the bets just reached on DAY.
pub const RIDE_DAY: u8 = 1;
/// A choice: ride them on NIGHT.
pub const RIDE_NIGHT: u8 = 2;
/// The timeout rule's step after a ride: its flip.
pub const FLIP: u8 = 3;

/// A choice in `shown` is `TAKE_MARK + choice`.
pub const TAKE_MARK: u8 = 0x10;
/// The last byte of a settled round's outcome.
pub const END: u8 = 0xFF;

/// How long a round waits for TAKE or a ride.
pub const DECISION_MS: u64 = 12_000;

/// Rung `k`'s worth in hundredths.
pub fn worth(k: u8) -> Option<u128> {
    (1..=TOP)
        .contains(&k)
        .then(|| HUNDREDTHS[usize::from(k) - 1])
}

/// The face and rung a bet id names.
pub fn bet_of(kind: u64) -> Option<(u8, u8)> {
    match kind {
        1..=10 => Some((DAY, kind as u8)),
        11..=20 => Some((NIGHT, (kind - NIGHT_BASE) as u8)),
        _ => None,
    }
}

/// C per unit of a bet to rung `k`, credited at acceptance: `1 − m_k / (100 · 2^k)`.
pub fn edge_to(k: u8) -> Option<Frac> {
    let m = worth(k)?;
    let den = 100u128 << k;
    Some(lowest(den - m, den))
}

/// C per unit staked of a ride from rung `j` to `j + 1`: `(2 m_j − m_{j+1}) / 200`.
pub fn ride_edge(j: u8) -> Option<Frac> {
    let (a, b) = (worth(j)?, worth(j.checked_add(1)?)?);
    Some(lowest(2 * a - b, 200))
}

/// Where a bet stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Riding: its next flip is still to come.
    Live,
    /// Its face lost a flip.
    Lost,
    /// It has just reached its rung; the round waits to know whether it rides.
    Reached,
    /// Kept at its rung.
    Taken,
}

/// One bet on the disc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lamp {
    /// Its stake.
    pub stake: u128,
    /// The face it rides on now.
    pub face: u8,
    /// The rung it rides to now.
    pub target: u8,
    /// Flips won in a row.
    pub wins: u8,
    /// Where it stands.
    pub fate: Fate,
}

impl Lamp {
    /// What it returns as it stands: its rung's worth if taken, nothing if lost, `None` while it
    /// is still undecided.
    pub fn back(&self) -> Option<u128> {
        match self.fate {
            Fate::Lost => Some(0),
            Fate::Taken => self.stake.checked_mul(worth(self.wins)?).map(|x| x / 100),
            Fate::Live | Fate::Reached => None,
        }
    }
}

/// A round on the disc, replayed from its book and what it has shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disc {
    /// The bets, in the book's order.
    pub lamps: Vec<Lamp>,
    /// The flips so far, in order.
    pub flips: Vec<u8>,
    /// Whether the last event was a ride whose flip is still to come.
    pub ride_due: bool,
}

impl Disc {
    /// A book on the disc before its first flip; `None` for a bet the game does not have.
    pub fn new(bets: &[Bet]) -> Option<Disc> {
        let lamps = bets
            .iter()
            .map(|b| {
                let (face, target) = bet_of(b.kind)?;
                Some(Lamp {
                    stake: b.amount,
                    face,
                    target,
                    wins: 0,
                    fate: Fate::Live,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        (!lamps.is_empty()).then_some(Disc {
            lamps,
            flips: Vec::new(),
            ride_due: false,
        })
    }

    /// Whether the round waits for TAKE or a ride.
    pub fn waiting(&self) -> bool {
        self.lamps.iter().any(|l| l.fate == Fate::Reached)
    }

    /// Whether anything still rides.
    pub fn live(&self) -> bool {
        self.lamps.iter().any(|l| l.fate == Fate::Live)
    }

    /// Whether the round is over: every bet lost or taken.
    pub fn done(&self) -> bool {
        !self.waiting() && !self.live() && !self.ride_due
    }

    /// One flip landing on `face`.
    pub fn flip(&mut self, face: u8) -> Option<()> {
        if face > NIGHT || !self.live() || self.waiting() {
            return None;
        }
        self.flips.push(face);
        self.ride_due = false;
        for l in &mut self.lamps {
            if l.fate != Fate::Live {
                continue;
            }
            if l.face != face {
                l.fate = Fate::Lost;
                continue;
            }
            l.wins += 1;
            if l.wins == l.target {
                // A bet at the top can ride no further: it is taken there.
                l.fate = if l.target >= TOP {
                    Fate::Taken
                } else {
                    Fate::Reached
                };
            }
        }
        Some(())
    }

    /// TAKE: every bet just reached keeps its rung.
    pub fn take(&mut self) -> Option<()> {
        if !self.waiting() {
            return None;
        }
        for l in &mut self.lamps {
            if l.fate == Fate::Reached {
                l.fate = Fate::Taken;
            }
        }
        Some(())
    }

    /// A ride on `face`: every bet just reached rides one rung higher. Returns its C, a charge per
    /// riding bet.
    pub fn ride(&mut self, face: u8) -> Option<Vec<Charge>> {
        if !self.waiting() || face > NIGHT {
            return None;
        }
        let mut charges = Vec::new();
        for l in &mut self.lamps {
            if l.fate == Fate::Reached {
                charges.push(Charge {
                    amount: l.stake,
                    edge: ride_edge(l.wins)?,
                });
                l.face = face;
                l.target = l.wins + 1;
                l.fate = Fate::Live;
            }
        }
        self.ride_due = true;
        Some(charges)
    }

    /// What each bet returns, once the round is over.
    pub fn returns(&self) -> Option<Vec<u128>> {
        if !self.done() {
            return None;
        }
        self.lamps.iter().map(Lamp::back).collect()
    }

    /// The choices the round takes now.
    pub fn choices(&self) -> Vec<u8> {
        if self.ride_due {
            vec![FLIP]
        } else if self.waiting() {
            vec![TAKE, RIDE_DAY, RIDE_NIGHT]
        } else {
            Vec::new()
        }
    }
}

/// A round replayed from its book and what it has shown.
pub fn replay(bets: &[Bet], shown: &[u8]) -> Option<Disc> {
    replay_charged(bets, shown).map(|(d, _)| d)
}

/// A round replayed from its book and what it has shown, with every charge it has credited: the
/// bets' C at acceptance, then each ride's.
pub fn replay_charged(bets: &[Bet], shown: &[u8]) -> Option<(Disc, Vec<Charge>)> {
    let mut d = Disc::new(bets)?;
    let mut charges = Equinox.charges(bets);
    for &b in shown {
        match b {
            DAY | NIGHT => d.flip(b)?,
            x if x == TAKE_MARK + TAKE => d.take()?,
            x if x == TAKE_MARK + RIDE_DAY => charges.extend(d.ride(DAY)?),
            x if x == TAKE_MARK + RIDE_NIGHT => charges.extend(d.ride(NIGHT)?),
            _ => return None,
        }
    }
    Some((d, charges))
}

/// Flips until the round waits for a choice or is over, each flip from this step's draws.
fn run(d: &mut Disc, shown: &mut Vec<u8>, draws: &mut Draws) -> Option<()> {
    while d.live() && !d.waiting() {
        let f = draws.int(2) as u8;
        d.flip(f)?;
        shown.push(f);
    }
    Some(())
}

/// What a step came to: over, or waiting with `charges` to credit.
fn step_of(d: &Disc, mut shown: Vec<u8>, charges: Vec<Charge>) -> Option<Step> {
    if d.done() {
        let returns = d.returns()?;
        shown.push(END);
        return Some(Step::Done {
            outcome: shown,
            returns,
        });
    }
    Some(Step::Open { shown, charges })
}

/// The game.
pub struct Equinox;

impl Game for Equinox {
    fn id(&self) -> GameId {
        EQUINOX
    }

    fn name(&self) -> &'static str {
        "coin-flip"
    }

    fn catalogue(&self) -> Vec<Entry> {
        let top = HUNDREDTHS[usize::from(TOP) - 1];
        [DAY, NIGHT]
            .into_iter()
            .flat_map(|face| (1..=TOP).map(move |k| (face, k)))
            .map(|(face, k)| {
                let h = HUNDREDTHS[usize::from(k) - 1];
                let (p, q) = lowest_pair(h - 100, 100);
                let word = if face == DAY { "Day" } else { "Night" };
                Entry {
                    kind: u64::from(k) + if face == DAY { 0 } else { NIGHT_BASE },
                    label: format!("{word} {k} in a row (×{}.{:02})", h / 100, h % 100),
                    mnemonic: format!("{}{k}", if face == DAY { "d" } else { "n" }),
                    wager: "equinox",
                    // Any bet may be ridden by hand to the top: its best win is the top rung's.
                    pays: (top - 100).div_ceil(100),
                    ratio: Some((p, q)),
                    half_on_tie: false,
                    edge: edge_to(k).expect("every rung has a worth"),
                    removable: false,
                }
            })
            .collect()
    }

    /// The stake, and the most the bets of one face win ridden to the top: the first flip loses
    /// every bet of the other face.
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let d = Disc::new(bets)?;
        let (mut day, mut night) = (0u128, 0u128);
        for l in &d.lamps {
            let side = if l.face == DAY { &mut day } else { &mut night };
            *side = side.checked_add(l.stake)?;
        }
        let stake = day.checked_add(night)?;
        let best = day
            .max(night)
            .checked_mul(HUNDREDTHS[usize::from(TOP) - 1])?
            / 100;
        Some(Worst {
            most_stake: stake,
            max_profit: best.saturating_sub(stake),
        })
    }

    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        let mut d = Disc::new(bets)?;
        let mut shown = Vec::new();
        run(&mut d, &mut shown, draws)?;
        step_of(&d, shown, Vec::new())
    }

    fn raise(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
    ) -> Result<u128, &'static str> {
        let d = replay(bets, shown).ok_or("house/not-now")?;
        if d.choices().contains(&choice) {
            Ok(0)
        } else {
            Err("house/not-now")
        }
    }

    fn act(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
        draws: &mut Draws,
    ) -> Option<Step> {
        let mut d = replay(bets, shown)?;
        if !d.choices().contains(&choice) {
            return None;
        }
        let mut shown = shown.to_vec();
        match choice {
            TAKE => {
                d.take()?;
                shown.push(TAKE_MARK + TAKE);
                run(&mut d, &mut shown, draws)?;
                step_of(&d, shown, Vec::new())
            }
            RIDE_DAY | RIDE_NIGHT => {
                let charges = d.ride(if choice == RIDE_DAY { DAY } else { NIGHT })?;
                shown.push(TAKE_MARK + choice);
                // The ride's C is credited with this step; its flip is the next step's, at once.
                Some(Step::Open { shown, charges })
            }
            FLIP => {
                run(&mut d, &mut shown, draws)?;
                step_of(&d, shown, Vec::new())
            }
            _ => None,
        }
    }

    fn decision_ms(&self) -> u64 {
        DECISION_MS
    }

    /// A ride's flip comes in the next block.
    fn wait_ms(&self, bets: &[Bet], shown: &[u8]) -> u64 {
        match replay(bets, shown) {
            Some(d) if d.ride_due => 1,
            _ => DECISION_MS,
        }
    }

    /// Out of time: the bets reached are taken; a ride's flip is made.
    fn timeout(&self, bets: &[Bet], shown: &[u8]) -> Timeout {
        match replay(bets, shown) {
            Some(d) if d.ride_due => Timeout::Choose(FLIP),
            Some(d) if d.waiting() => Timeout::Choose(TAKE),
            _ => Timeout::Wait,
        }
    }

    /// A settled round's outcome is its events then [`END`]: the book replayed on them.
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let (last, shown) = outcome.split_last()?;
        if *last != END {
            return None;
        }
        replay(bets, shown)?.returns()
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn lowest_pair(a: u128, b: u128) -> (u128, u128) {
    let g = gcd(a, b).max(1);
    (a / g, b / g)
}

fn lowest(num: u128, den: u128) -> Frac {
    let (num, den) = lowest_pair(num, den);
    Frac { num, den }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: u128 = 1_000_000_000_000_000_000;

    #[test]
    fn the_ladder_climbs_within_the_top_return() {
        assert!(HUNDREDTHS
            .windows(2)
            .all(|w| w[1] > w[0] && w[1] < 2 * w[0]));
        assert!(HUNDREDTHS[9] < 100_000);
        assert_eq!(edge_to(1), Some(Frac { num: 1, den: 50 }));
        assert_eq!(ride_edge(1), Some(Frac { num: 1, den: 25 }));
        assert_eq!(ride_edge(TOP), None);
    }

    #[test]
    fn a_bet_rides_to_its_rung_and_a_ride_goes_one_higher() {
        let bets = [
            Bet {
                kind: 1,
                amount: ONE,
            },
            Bet {
                kind: 3,
                amount: ONE,
            },
            Bet {
                kind: 11,
                amount: ONE,
            },
        ];
        let mut d = Disc::new(&bets).unwrap();
        d.flip(DAY).unwrap();
        assert_eq!(d.lamps[2].fate, Fate::Lost);
        assert!(d.waiting());
        assert_eq!(d.choices(), vec![TAKE, RIDE_DAY, RIDE_NIGHT]);
        let c = d.ride(NIGHT).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(d.choices(), vec![FLIP]);
        d.flip(DAY).unwrap();
        // The ride on NIGHT lost; DAY to 3 rides on.
        assert_eq!(d.lamps[0].fate, Fate::Lost);
        assert_eq!(d.lamps[1].fate, Fate::Live);
        d.flip(DAY).unwrap();
        assert!(d.waiting());
        d.take().unwrap();
        assert_eq!(d.returns(), Some(vec![0, ONE * 752 / 100, 0]));
        let shown = [DAY, TAKE_MARK + RIDE_NIGHT, DAY, DAY, TAKE_MARK + TAKE];
        assert_eq!(replay(&bets, &shown), Some(d));
        assert_eq!(
            replay(&bets, &[DAY, DAY]),
            None,
            "a flip while a choice waits"
        );
    }

    #[test]
    fn the_worst_case_is_one_faces_bets_at_the_top() {
        let w = Equinox
            .worst(&[
                Bet {
                    kind: 1,
                    amount: ONE,
                },
                Bet {
                    kind: 12,
                    amount: 2 * ONE,
                },
            ])
            .unwrap();
        assert_eq!(w.most_stake, 3 * ONE);
        assert_eq!(w.max_profit, 2 * ONE * 83668 / 100 - 3 * ONE);
    }
}
