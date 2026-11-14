//! The tables in house mode, each priced at its true odds (`docs/build/HOUSE-MODE.md`, section 1;
//! `app/platform/score/house/odds.mjs`; `docs/build/HOUSE-API.md` for the kinds and the draws).
//!
//! A bet names a kind and an amount. A bet that wins returns `amount x price` (the stake
//! included), a push returns the amount, a loss nothing; every price is `(1 - P(push)) / P(win)`,
//! so every bet's expectation is exactly zero. Five tables are decided by one seed: Roulette,
//! Dragon Tiger, Craps, The Well and Hold the Line. Sprint and Blackjack ask the player between
//! draws (`Round` in `state.rs`; Blackjack's pricing is `blackjack.rs`).

use crate::frac::Ratio;
use mine_core::Hash;
use mine_kernel::GameId;

/// Roulette: 36 pockets, no zero.
pub const ROULETTE: GameId = GameId(6);
/// Dragon Tiger: two different cards of one suit.
pub const DRAGON_TIGER: GameId = GameId(7);
/// Craps: rolls until a 7.
pub const CRAPS: GameId = GameId(8);
/// Blackjack: every step priced.
pub const BLACKJACK: GameId = GameId(9);
/// Sprint: the floor shown, a card played, a slip.
pub const SPRINT: GameId = GameId(10);
/// The Well: an ask against the water.
pub const THE_WELL: GameId = GameId(11);
/// Hold the Line: a ride against the lamp.
pub const HOLD_THE_LINE: GameId = GameId(12);

/// Every table with a house mode, in the catalogue's order.
pub const GAMES: [GameId; 7] = [
    ROULETTE,
    DRAGON_TIGER,
    CRAPS,
    BLACKJACK,
    SPRINT,
    THE_WELL,
    HOLD_THE_LINE,
];

/// The most bets a round may hold.
pub const MOST_BETS: usize = 16;

/// Craps' cap: a sequence with no 7 in this many rolls ends, and what it left undecided pushes.
pub const CRAPS_CAP: u32 = 120;

/// The ways of each total of two dice, of 36.
pub const WAYS: [u128; 13] = [0, 0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1];

/// The numbers a Craps Yes or No may name: every total but 7.
pub const CRAPS_NUMBERS: [u8; 10] = [2, 3, 4, 5, 6, 8, 9, 10, 11, 12];

/// Hold the Line: the weights of the lamp going out at levels 2 to 6, and of reaching the
/// bottom (level 7), of 16.
pub const LAMP: [u128; 6] = [4, 3, 3, 2, 2, 2];

/// One bet of a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bet {
    /// What it is on (`docs/build/HOUSE-API.md`, "Kinds").
    pub kind: u64,
    /// Its stake, in the smallest unit of MINE.
    pub amount: u128,
}

/// What became of one bet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decided {
    /// It won, and returns its amount times this.
    Win(Ratio),
    /// Its amount back.
    Push,
    /// Nothing back.
    Lose,
}

/// Craps kinds.
pub mod craps_kind {
    /// Pass: on the come-out a 7 or 11 wins, a 2, 3 or 12 loses; else the point before a 7.
    pub const PASS: u64 = 1;
    /// Don't Pass: a 2, 3 or 12 on the come-out wins, a 7 or 11 loses; else a 7 before the point.
    pub const DONT_PASS: u64 = 2;
    /// Yes N is `YES + N`: N comes before the 7.
    pub const YES: u64 = 100;
    /// No N is `NO + N`: the 7 comes before N.
    pub const NO: u64 = 200;
}

/// Dragon Tiger: the side of a kind is its bit 8 (0 Dragon, 1 Tiger) and its least margin its
/// low byte, 1 to 12: the side's card is higher by at least the margin.
pub fn dt_kind(tiger: bool, margin: u64) -> u64 {
    (u64::from(tiger) << 8) | margin
}

/// The ordered pairs of 156 in which one side is higher by at least `j`.
fn dt_count(j: u128) -> u128 {
    (13 - j) * (14 - j) / 2
}

/// The price of a kind on a table decided by one seed, if the kind is one.
pub fn price(game: GameId, kind: u64) -> Option<Ratio> {
    match game {
        ROULETTE => {
            // Any set of 1 to 35 pockets, as bits 0 to 35 for pockets 1 to 36.
            let k = u128::from(kind.count_ones());
            (kind >> 36 == 0 && (1..=35).contains(&k)).then(|| Ratio::new(36, k))
        }
        DRAGON_TIGER => {
            let j = u128::from(kind & 0xff);
            (kind >> 9 == 0 && (1..=12).contains(&j)).then(|| Ratio::new(156, dt_count(j)))
        }
        CRAPS => {
            use craps_kind::*;
            match kind {
                PASS => Some(Ratio::new(495, 244)),
                DONT_PASS => Some(Ratio::new(495, 251)),
                k if (YES + 2..=YES + 12).contains(&k) && k != YES + 7 => {
                    let w = WAYS[(k - YES) as usize];
                    Some(Ratio::new(w + 6, w))
                }
                k if (NO + 2..=NO + 12).contains(&k) && k != NO + 7 => {
                    let w = WAYS[(k - NO) as usize];
                    Some(Ratio::new(w + 6, 6))
                }
                _ => None,
            }
        }
        THE_WELL => (1..=20)
            .contains(&kind)
            .then(|| Ratio::new(21, 21 - u128::from(kind))),
        HOLD_THE_LINE => (2..=6).contains(&kind).then(|| Ratio::new(16, lit(kind))),
        _ => None,
    }
}

/// Hold the Line: of 16, how often the lamp is still lit past level `d`.
pub fn lit(d: u64) -> u128 {
    LAMP.iter()
        .enumerate()
        .filter(|(i, _)| *i as u64 + 2 > d)
        .map(|(_, w)| *w)
        .sum()
}

/// Pass's chance of winning, 244/495, as the screen shows it.
pub const PASS_WINS: (u128, u128) = (244, 495);

/// The reference edge of a bet for the saved figure (`HOUSE-MODE.md`, section 5): what a
/// conventional casino's same bet costs, as a share of the stake.
pub fn edge(game: GameId, kind: u64) -> Ratio {
    let none = Ratio::new(3, 220);
    match game {
        ROULETTE => Ratio::new(1, 37),
        DRAGON_TIGER if kind & 0xff == 1 => Ratio::new(31, 830),
        CRAPS => {
            use craps_kind::*;
            match kind {
                PASS => Ratio::new(7, 495),
                DONT_PASS => Ratio::new(3, 220),
                k if k > NO => match k - NO {
                    6 | 8 => Ratio::new(1, 44),
                    5 | 9 => Ratio::new(1, 50),
                    4 | 10 => Ratio::new(1, 60),
                    _ => none,
                },
                k if k > YES => match k - YES {
                    6 | 8 => Ratio::new(1, 66),
                    5 | 9 => Ratio::new(1, 25),
                    4 | 10 => Ratio::new(1, 15),
                    _ => none,
                },
                _ => none,
            }
        }
        BLACKJACK => Ratio::new(1, 200),
        _ => none,
    }
}

/// What a table decided by one seed drew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// Roulette's pocket, 1 to 36.
    Pocket(u8),
    /// Dragon Tiger's two cards, 1 to 13, never equal.
    Cards {
        /// Dragon's.
        dragon: u8,
        /// Tiger's.
        tiger: u8,
    },
    /// Craps' totals, in order: ending at the first 7, or at the cap.
    Rolls(Vec<u8>),
    /// The Well's water, 0 to 20.
    Water(u8),
    /// Hold the Line: the level the lamp went out at, 2 to 6, or 7 for the bottom.
    Out(u8),
}

/// Draws a one-seed table's outcome from its seed (`docs/build/HOUSE-API.md`, "The draw").
pub fn draw(game: GameId, seed: &Hash, round: u64) -> Option<Drawn> {
    use crate::draw::int;
    Some(match game {
        ROULETTE => Drawn::Pocket(int(seed, round, 0, 36) as u8 + 1),
        DRAGON_TIGER => {
            let dragon = int(seed, round, 0, 13) as u8 + 1;
            let mut tiger = int(seed, round, 1, 12) as u8 + 1;
            if tiger >= dragon {
                tiger += 1;
            }
            Drawn::Cards { dragon, tiger }
        }
        CRAPS => {
            let mut rolls = Vec::new();
            for k in 0..CRAPS_CAP {
                let x = int(seed, round, k, 36) as u8;
                let total = x / 6 + 1 + x % 6 + 1;
                rolls.push(total);
                if total == 7 {
                    break;
                }
            }
            Drawn::Rolls(rolls)
        }
        THE_WELL => Drawn::Water(int(seed, round, 0, 21) as u8),
        HOLD_THE_LINE => {
            let x = int(seed, round, 0, 16);
            let mut level = 2u8;
            let mut acc = 0;
            for w in LAMP {
                acc += w;
                if x < acc {
                    break;
                }
                level += 1;
            }
            Drawn::Out(level)
        }
        _ => return None,
    })
}

/// Craps: what the sequence of totals decided for one kind.
fn craps_decided(kind: u64, rolls: &[u8]) -> Decided {
    use craps_kind::*;
    let price = price(CRAPS, kind).unwrap_or(Ratio::ONE);
    let sevened = rolls.last() == Some(&7);
    let before: &[u8] = if sevened {
        &rolls[..rolls.len() - 1]
    } else {
        rolls
    };
    match kind {
        PASS | DONT_PASS => {
            let pass = match rolls.first() {
                None => None,
                Some(7 | 11) => Some(true),
                Some(2 | 3 | 12) => Some(false),
                Some(&point) => {
                    if rolls[1..].iter().position(|t| *t == point).is_some() {
                        Some(true)
                    } else if sevened {
                        Some(false)
                    } else {
                        None
                    }
                }
            };
            match pass {
                None => Decided::Push,
                Some(p) if p == (kind == PASS) => Decided::Win(price),
                Some(_) => Decided::Lose,
            }
        }
        k if k > NO => {
            let n = (k - NO) as u8;
            if before.contains(&n) {
                Decided::Lose
            } else if sevened {
                Decided::Win(price)
            } else {
                Decided::Push
            }
        }
        k => {
            let n = (k - YES) as u8;
            if before.contains(&n) {
                Decided::Win(price)
            } else if sevened {
                Decided::Lose
            } else {
                Decided::Push
            }
        }
    }
}

/// What a one-seed table's draw decided for one bet's kind.
pub fn decided(game: GameId, kind: u64, drawn: &Drawn) -> Decided {
    let Some(price) = price(game, kind) else {
        return Decided::Push;
    };
    let win = match (game, drawn) {
        (ROULETTE, Drawn::Pocket(p)) => kind >> (p - 1) & 1 == 1,
        (DRAGON_TIGER, Drawn::Cards { dragon, tiger }) => {
            let (mine, theirs) = if kind >> 8 & 1 == 1 {
                (*tiger, *dragon)
            } else {
                (*dragon, *tiger)
            };
            i64::from(mine) - i64::from(theirs) >= (kind & 0xff) as i64
        }
        (CRAPS, Drawn::Rolls(rolls)) => return craps_decided(kind, rolls),
        (THE_WELL, Drawn::Water(w)) => u64::from(*w) >= kind,
        (HOLD_THE_LINE, Drawn::Out(level)) => u64::from(*level) > kind,
        _ => return Decided::Push,
    };
    if win {
        Decided::Win(price)
    } else {
        Decided::Lose
    }
}

/// The most and the least a set of bets on a one-seed table can return, in units, over every
/// outcome: the most with each win's last unit counted (so the cover always holds), the least
/// with none (the saved figure's `G`).
pub fn extremes(game: GameId, bets: &[Bet]) -> (u128, u128) {
    let at = |drawn: &Drawn| -> (u128, u128) {
        let (mut most, mut least) = (0u128, 0u128);
        for bet in bets {
            match decided(game, bet.kind, drawn) {
                Decided::Win(p) => {
                    most += p.ceil_of(bet.amount);
                    least += p.of(bet.amount).0;
                }
                Decided::Push => {
                    most += bet.amount;
                    least += bet.amount;
                }
                Decided::Lose => {}
            }
        }
        (most, least)
    };
    let mut outcomes: Vec<Drawn> = Vec::new();
    match game {
        ROULETTE => outcomes.extend((1..=36).map(Drawn::Pocket)),
        DRAGON_TIGER => {
            for dragon in 1..=13 {
                for tiger in (1..=13).filter(|t| *t != dragon) {
                    outcomes.push(Drawn::Cards { dragon, tiger });
                }
            }
        }
        THE_WELL => outcomes.extend((0..=20).map(Drawn::Water)),
        HOLD_THE_LINE => outcomes.extend((2..=7).map(Drawn::Out)),
        CRAPS => return craps_extremes(bets),
        _ => return (0, 0),
    }
    outcomes
        .iter()
        .map(at)
        .fold((0, u128::MAX), |(m, l), (a, b)| (m.max(a), l.min(b)))
}

/// Craps' extremes without walking every sequence. An outcome is: the come-out total; for a
/// point, whether it came again before the 7; and which other numbers came before the 7. Each
/// number's Yes and No depend only on whether it came, so given the first two the best and the
/// worst choose each number on its own. A capped sequence returns neither more than the best nor
/// less than the worst (each bet it leaves undecided is a fair mixture of its two ends), so it is
/// not walked. `tests/craps.rs` checks this against every short sequence.
fn craps_extremes(bets: &[Bet]) -> (u128, u128) {
    use craps_kind::*;
    let (mut most, mut least) = (0u128, u128::MAX);
    let value = |bet: &Bet, win: bool| -> (u128, u128) {
        if win {
            let p = price(CRAPS, bet.kind).unwrap_or(Ratio::ONE);
            (p.ceil_of(bet.amount), p.of(bet.amount).0)
        } else {
            (0, 0)
        }
    };
    for first in 2..=12u8 {
        let point = !matches!(first, 2 | 3 | 7 | 11 | 12);
        for again in [false, true] {
            if again && !point {
                continue;
            }
            let pass = match first {
                7 | 11 => true,
                2 | 3 | 12 => false,
                _ => again,
            };
            let (mut hi, mut lo) = (0u128, 0u128);
            for bet in bets
                .iter()
                .filter(|b| b.kind == PASS || b.kind == DONT_PASS)
            {
                let (a, b) = value(bet, pass == (bet.kind == PASS));
                hi += a;
                lo += b;
            }
            for n in CRAPS_NUMBERS {
                // Whether n came before the 7: forced for the come-out, free for the rest.
                let choices: &[bool] = if first == 7 {
                    &[false]
                } else if n == first {
                    &[true]
                } else {
                    &[false, true]
                };
                let (mut best, mut worst) = (0u128, u128::MAX);
                for &came in choices {
                    let (mut a, mut b) = (0u128, 0u128);
                    for bet in bets
                        .iter()
                        .filter(|b| b.kind == YES + u64::from(n) || b.kind == NO + u64::from(n))
                    {
                        let (x, y) = value(bet, came == (bet.kind == YES + u64::from(n)));
                        a += x;
                        b += y;
                    }
                    best = best.max(a);
                    worst = worst.min(b);
                }
                hi += best;
                lo += worst;
            }
            most = most.max(hi);
            least = least.min(lo);
        }
    }
    (most, least)
}

/// Whether a bet's kind is one of the game's, for a table of either kind.
pub fn valid_kind(game: GameId, kind: u64) -> bool {
    match game {
        BLACKJACK | SPRINT => kind == 0,
        _ => price(game, kind).is_some(),
    }
}

/// Sprint: of five slips, how many keep card `card` at or above floor `floor`.
pub fn sprint_stays(floor: u8, card: u8) -> u128 {
    (i64::from(floor) - i64::from(card) + 1).clamp(0, 5) as u128
}

/// Sprint: whether a card may be played on a floor: one to eight, and neither sure to fall nor
/// sure to stay.
pub fn sprint_playable(floor: u8, card: u8) -> bool {
    (1..=8).contains(&card) && (1..=4).contains(&sprint_stays(floor, card))
}

/// Sprint: the card played for a seat that did not choose in time: the one that stays most
/// often without being sure to (four of five slips).
pub fn sprint_default(floor: u8) -> u8 {
    floor - 3
}
