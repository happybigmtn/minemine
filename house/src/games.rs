//! The tables in house mode, each bet priced at true odds (`docs/build/HOUSE-MODE.md`, section 1
//! and GDD decision 145; `docs/build/HOUSE-API.md` and `docs/build/house-catalogue.json` for every
//! kind).
//!
//! **The casino games are the engine's** (rsociety-company `products/edge`, GDD decision 145):
//! Roulette, Dragon Tiger and Craps here, Baccarat in `baccarat.rs`. Each kind settles by the
//! engine's own rules and conventional schedule, and is paid at true odds by `schedule.rs`: every
//! winning class's profit scaled by one exact factor so the bet's expectation is its stake. The
//! engine's expected cost of the conventional schedule, `C`, is the saved figure's reference.
//! Kinds the engine has no counterpart for are ours, priced at true odds directly, with the
//! reference edge 3/220 (Don't Pass's, `HOUSE-MODE.md` section 5).
//!
//! **Our own tables**: The Well and Hold the Line are decided by one seed here; Sprint and
//! Blackjack ask the player between draws (`round.rs`; Blackjack's pricing is `blackjack.rs`).

use crate::frac::Ratio;
use crate::schedule::Schedule;
use mine_core::Hash;
use mine_kernel::GameId;

/// Roulette: a single-zero wheel of 37 pockets.
pub const ROULETTE: GameId = GameId(6);
/// Dragon Tiger: two cards from a fresh eight-deck shoe.
pub const DRAGON_TIGER: GameId = GameId(7);
/// Craps: the engine's whole catalogue, and our Yes and No.
pub const CRAPS: GameId = GameId(8);
/// Blackjack: every step priced.
pub const BLACKJACK: GameId = GameId(9);
/// Sprint: the floor shown, a card played, a slip.
pub const SPRINT: GameId = GameId(10);
/// The Well: an ask against the water.
pub const THE_WELL: GameId = GameId(11);
/// Hold the Line: a ride against the lamp.
pub const HOLD_THE_LINE: GameId = GameId(12);
/// Baccarat: a house-only table, from a fresh eight-deck shoe (`baccarat.rs`).
pub const BACCARAT: GameId = GameId(20);

/// Every table with a house mode, in the catalogue's order.
pub const GAMES: [GameId; 8] = [
    ROULETTE,
    DRAGON_TIGER,
    CRAPS,
    BLACKJACK,
    SPRINT,
    THE_WELL,
    HOLD_THE_LINE,
    BACCARAT,
];

/// The most bets a round may hold.
pub const MOST_BETS: usize = 16;

/// Craps' cap: a sequence that has not decided every bet in this many rolls ends, and what it
/// left undecided pushes.
pub const CRAPS_CAP: u32 = 120;

/// The ways of each total of two dice, of 36.
pub const WAYS: [u128; 13] = [0, 0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1];

/// The numbers a Craps Yes or No may name: every total but 7.
pub const CRAPS_NUMBERS: [u8; 10] = [2, 3, 4, 5, 6, 8, 9, 10, 11, 12];

/// The points.
pub const POINTS: [u8; 6] = [4, 5, 6, 8, 9, 10];

/// Hold the Line: the weights of the lamp going out at levels 2 to 6, and of reaching the
/// bottom (level 7), of 16.
pub const LAMP: [u128; 6] = [4, 3, 3, 2, 2, 2];

/// The reference edge of our own bets that have no conventional counterpart.
pub const OURS: Ratio = Ratio { num: 3, den: 220 };

/// The red numbers of a roulette board.
pub const RED: [u8; 18] = [1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36];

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
    /// It returns its amount times this, the stake included: more than one for a win, a half for
    /// Dragon Tiger's half back on a tie.
    Pays(Ratio),
    /// Its amount back: a push, or a bet a capped Craps sequence left undecided.
    Push,
    /// Nothing back.
    Lose,
}

/// Craps kinds (`docs/build/HOUSE-API.md`, "Craps").
pub mod craps_kind {
    /// Pass Line.
    pub const PASS: u64 = 1;
    /// Don't Pass, 12 barred.
    pub const DONT_PASS: u64 = 2;
    /// Odds taken behind Pass: working if the come-out sets a point, returned if not.
    pub const PASS_ODDS: u64 = 3;
    /// Odds laid behind Don't Pass: working if the come-out sets a point, returned if not.
    pub const DONT_ODDS: u64 = 4;
    /// Hard N is `HARD + N`, for N of 4, 6, 8, 10: N as a pair before N the easy way or a 7.
    pub const HARD: u64 = 50;
    /// The Field: 3, 4, 9, 10, 11 pay even, 2 and 12 double, on the next roll.
    pub const FIELD: u64 = 70;
    /// Any Seven, on the next roll.
    pub const SEVEN: u64 = 71;
    /// Any Craps (2, 3, 12), on the next roll.
    pub const ANY_CRAPS: u64 = 72;
    /// A 2 on the next roll.
    pub const TWO: u64 = 73;
    /// A 3 on the next roll.
    pub const THREE: u64 = 74;
    /// An 11 on the next roll.
    pub const ELEVEN: u64 = 75;
    /// A 12 on the next roll.
    pub const TWELVE: u64 = 76;
    /// C and E: any craps or an 11, on the next roll.
    pub const C_AND_E: u64 = 77;
    /// Yes N is `YES + N`: N comes before the 7 (for a point, the engine's Place to Win).
    pub const YES: u64 = 100;
    /// No N is `NO + N`: the 7 comes before N (for a point, the engine's Place to Lose).
    pub const NO: u64 = 200;
}

/// Dragon Tiger kinds.
pub mod dt_kind {
    /// Dragon: higher than Tiger; half back on a tie of ranks.
    pub const DRAGON: u64 = 1;
    /// Tiger: higher than Dragon; half back on a tie of ranks.
    pub const TIGER: u64 = 2;
    /// A tie of ranks.
    pub const TIE: u64 = 3;
    /// A tie of rank and suit.
    pub const SUITED_TIE: u64 = 4;
    /// Ours: Dragon higher by at least `j` (1 to 12) is `DRAGON_BY + j`; no half back.
    pub const DRAGON_BY: u64 = 0x100;
    /// Ours: Tiger higher by at least `j` is `TIGER_BY + j`.
    pub const TIGER_BY: u64 = 0x200;
}

/// A card from an eight-deck shoe: rank 1 (ace) to 13 (king), suit 0 to 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    /// 1 to 13.
    pub rank: u8,
    /// 0 to 3.
    pub suit: u8,
}

/// The card at position `x` of an ordered shoe of `decks` decks: rank `x mod 13 + 1`, suit
/// `(x div 13) mod 4`.
pub fn card_at(x: u128) -> Card {
    Card {
        rank: (x % 13) as u8 + 1,
        suit: ((x / 13) % 4) as u8,
    }
}

/// Draws `n` cards from a fresh shoe of `decks` decks, without replacement: the `i`-th is the
/// draw `int(52 x decks - i)` among the positions not yet taken, in order (`HOUSE-API.md`).
pub fn deal(seed: &Hash, round: u64, decks: u128, n: u32) -> Vec<Card> {
    let mut taken: Vec<u128> = Vec::new();
    let mut out = Vec::new();
    for i in 0..n {
        let mut x = crate::draw::int(seed, round, i, 52 * decks - u128::from(i));
        // The x-th free position: step over every taken one at or below it, smallest first.
        let mut sorted = taken.clone();
        sorted.sort_unstable();
        for t in sorted {
            if t <= x {
                x += 1;
            }
        }
        taken.push(x);
        out.push(card_at(x));
    }
    out
}

/// The conventional schedule of a kind and its price at true odds, if the kind is one, with
/// whether it is ours (no conventional counterpart).
pub fn schedule(game: GameId, kind: u64) -> Option<(Schedule, bool)> {
    let r = Ratio::new;
    let two = |p: Ratio, g: Ratio| Schedule::new(&[(p, g), (crate::schedule::sub(Ratio::ONE, p), Ratio::ZERO)]);
    match game {
        ROULETTE => {
            // Any set of 1 to 36 of the 37 pockets, as bits 0 (zero) to 36.
            let k = u128::from(kind.count_ones());
            if kind >> 37 != 0 || !(1..=36).contains(&k) {
                return None;
            }
            // The single-zero wheel pays 36/k on the conventional board.
            Some((two(r(k, 37), r(36, k)), false))
        }
        DRAGON_TIGER => {
            use dt_kind::*;
            // Two cards from 416: equal ranks 31 of 415, equal rank and suit 7 of 415.
            let tie = r(31, 415);
            Some(match kind {
                DRAGON | TIGER => (
                    Schedule::new(&[(r(192, 415), Ratio::whole(2)), (tie, r(1, 2)), (r(192, 415), Ratio::ZERO)]),
                    false,
                ),
                TIE => (two(tie, Ratio::whole(12)), false),
                SUITED_TIE => (two(r(7, 415), Ratio::whole(51)), false),
                k if (DRAGON_BY + 1..=DRAGON_BY + 12).contains(&k) || (TIGER_BY + 1..=TIGER_BY + 12).contains(&k) => {
                    let j = u128::from(k & 0xff);
                    // Rank pairs with one higher by at least j, each pair (32/416)(32/415).
                    let pairs = (13 - j) * (14 - j) / 2;
                    let p = r(pairs * 32 * 32, 416 * 415);
                    (two(p, r(1, 1).mul(Ratio::new(p.den, p.num))), true)
                }
                _ => return None,
            })
        }
        CRAPS => craps_schedule(kind),
        THE_WELL => (1..=20).contains(&kind).then(|| {
            let p = r(21 - u128::from(kind), 21);
            (two(p, Ratio::new(p.den, p.num)), true)
        }),
        HOLD_THE_LINE => (2..=6).contains(&kind).then(|| {
            let p = r(lit(kind), 16);
            (two(p, Ratio::new(p.den, p.num)), true)
        }),
        BACCARAT => crate::baccarat::schedule(kind).map(|s| (s, false)),
        _ => None,
    }
}

/// The true odds of a point: what one unit of odds wins taken (`dark` false) or laid.
pub fn odds_ratio(point: u8, dark: bool) -> Ratio {
    let w = WAYS[point as usize];
    if dark {
        Ratio::new(w, 6)
    } else {
        Ratio::new(6, w)
    }
}

fn craps_schedule(kind: u64) -> Option<(Schedule, bool)> {
    use crate::schedule::{add, sub};
    use craps_kind::*;
    let r = Ratio::new;
    let first = |n: u128| r(n, 36);
    let two = |p: Ratio, g: Ratio| Schedule::new(&[(p, g), (sub(Ratio::ONE, p), Ratio::ZERO)]);
    let before = |n: u8| r(WAYS[n as usize], WAYS[n as usize] + 6);
    Some(match kind {
        PASS => (two(r(244, 495), Ratio::whole(2)), false),
        DONT_PASS => {
            let mut win = first(3);
            for p in POINTS {
                win = add(win, first(WAYS[p as usize]).mul(sub(Ratio::ONE, before(p))));
            }
            let push = first(1);
            (
                Schedule::new(&[(win, Ratio::whole(2)), (push, Ratio::ONE), (sub(sub(Ratio::ONE, win), push), Ratio::ZERO)]),
                false,
            )
        }
        PASS_ODDS | DONT_ODDS => {
            let dark = kind == DONT_ODDS;
            let mut classes = Vec::new();
            let mut lose = Ratio::ZERO;
            for p in POINTS {
                let set = first(WAYS[p as usize]);
                let wins = if dark { sub(Ratio::ONE, before(p)) } else { before(p) };
                classes.push((set.mul(wins), add(Ratio::ONE, odds_ratio(p, dark))));
                lose = add(lose, set.mul(sub(Ratio::ONE, wins)));
            }
            classes.push((lose, Ratio::ZERO));
            classes.push((first(12), Ratio::ONE));
            (Schedule::new(&classes), false)
        }
        k if k > NO && k <= NO + 12 && k != NO + 7 && k != NO + 1 => {
            let n = (k - NO) as u8;
            let p = sub(Ratio::ONE, before(n));
            // The engine's Place to Lose: 5:11 on 4 and 10, 5:8 on 5 and 9, 4:5 on 6 and 8.
            match n {
                4 | 10 => (two(p, r(16, 11)), false),
                5 | 9 => (two(p, r(13, 8)), false),
                6 | 8 => (two(p, r(9, 5)), false),
                _ => (two(p, Ratio::new(p.den, p.num)), true),
            }
        }
        k if k > YES && k <= YES + 12 && k != YES + 7 && k != YES + 1 => {
            let n = (k - YES) as u8;
            let p = before(n);
            // The engine's Place to Win: 9:5 on 4 and 10, 7:5 on 5 and 9, 7:6 on 6 and 8.
            match n {
                4 | 10 => (two(p, r(14, 5)), false),
                5 | 9 => (two(p, r(12, 5)), false),
                6 | 8 => (two(p, r(13, 6)), false),
                _ => (two(p, Ratio::new(p.den, p.num)), true),
            }
        }
        k if [HARD + 4, HARD + 6, HARD + 8, HARD + 10].contains(&k) => {
            let n = (k - HARD) as u8;
            let p = r(1, WAYS[n as usize] + 6);
            (two(p, Ratio::whole(if n == 4 || n == 10 { 8 } else { 10 })), false)
        }
        FIELD => (
            Schedule::new(&[(first(14), Ratio::whole(2)), (first(2), Ratio::whole(3)), (first(20), Ratio::ZERO)]),
            false,
        ),
        SEVEN => (two(first(6), Ratio::whole(5)), false),
        ANY_CRAPS => (two(first(4), Ratio::whole(8)), false),
        TWO | TWELVE => (two(first(1), Ratio::whole(31)), false),
        THREE | ELEVEN => (two(first(2), Ratio::whole(16)), false),
        C_AND_E => (
            Schedule::new(&[(first(4), Ratio::whole(4)), (first(2), Ratio::whole(8)), (first(30), Ratio::ZERO)]),
            false,
        ),
        _ => return None,
    })
}

/// Hold the Line: of 16, how often the lamp is still lit past level `d`.
pub fn lit(d: u64) -> u128 {
    LAMP.iter()
        .enumerate()
        .filter(|(i, _)| *i as u64 + 2 > d)
        .map(|(_, w)| *w)
        .sum()
}

/// The reference cost per unit of a bet for the saved figure: the engine's `C` for its
/// conventional counterpart, 3/220 for ours, and 1/200 for Blackjack's hand
/// (`HOUSE-MODE.md` section 5).
pub fn edge(game: GameId, kind: u64) -> Ratio {
    match game {
        BLACKJACK => Ratio::new(1, 200),
        SPRINT => OURS,
        _ => match schedule(game, kind) {
            Some((_, true)) | None => OURS,
            Some((s, false)) => s.edge,
        },
    }
}

/// What a one-seed table drew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// Roulette's pocket, 0 to 36.
    Pocket(u8),
    /// Dragon Tiger's two cards.
    Cards {
        /// Dragon's.
        dragon: Card,
        /// Tiger's.
        tiger: Card,
    },
    /// Craps' rolls, each die 1 to 6, in order.
    Rolls(Vec<(u8, u8)>),
    /// The Well's water, 0 to 20.
    Water(u8),
    /// Hold the Line: the level the lamp went out at, 2 to 6, or 7 for the bottom.
    Out(u8),
    /// Baccarat's hands.
    Baccarat(crate::baccarat::Coup),
}

/// Draws a one-seed table's outcome from its seed (`docs/build/HOUSE-API.md`, "The draw").
/// Craps rolls until every bet is decided, or to its cap.
pub fn draw(game: GameId, seed: &Hash, round: u64, bets: &[Bet]) -> Option<Drawn> {
    use crate::draw::int;
    Some(match game {
        ROULETTE => Drawn::Pocket(int(seed, round, 0, 37) as u8),
        DRAGON_TIGER => {
            let cards = deal(seed, round, 8, 2);
            Drawn::Cards {
                dragon: cards[0],
                tiger: cards[1],
            }
        }
        CRAPS => {
            let mut rolls = Vec::new();
            for k in 0..CRAPS_CAP {
                let x = int(seed, round, k, 36) as u8;
                rolls.push((x / 6 + 1, x % 6 + 1));
                if bets.iter().all(|b| craps_class(b.kind, &rolls).is_some()) {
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
        BACCARAT => Drawn::Baccarat(crate::baccarat::coup(&deal(seed, round, 8, 6))),
        _ => return None,
    })
}

/// Craps: the class of its schedule a sequence of rolls has decided a kind into, or none yet.
pub fn craps_class(kind: u64, rolls: &[(u8, u8)]) -> Option<usize> {
    use craps_kind::*;
    let total = |d: &(u8, u8)| d.0 + d.1;
    let comeout = total(rolls.first()?);
    let after = &rolls[1..];
    // For a line bet with a point: whether the point (true) or a 7 (false) came first after it.
    let point_first = |p: u8| after.iter().map(total).find(|t| *t == p || *t == 7).map(|t| t == p);
    match kind {
        PASS => match comeout {
            7 | 11 => Some(0),
            2 | 3 | 12 => Some(1),
            p => point_first(p).map(|won| if won { 0 } else { 1 }),
        },
        DONT_PASS => match comeout {
            2 | 3 => Some(0),
            12 => Some(1),
            7 | 11 => Some(2),
            p => point_first(p).map(|won| if won { 2 } else { 0 }),
        },
        PASS_ODDS | DONT_ODDS => {
            let dark = kind == DONT_ODDS;
            match POINTS.iter().position(|p| *p == comeout) {
                None => Some(7),
                Some(i) => point_first(comeout).map(|won| if won != dark { i } else { 6 }),
            }
        }
        k if k > NO && k <= NO + 12 => {
            let n = (k - NO) as u8;
            rolls.iter().map(total).find(|t| *t == n || *t == 7).map(|t| usize::from(t == n))
        }
        k if k > YES && k <= YES + 12 => {
            let n = (k - YES) as u8;
            rolls.iter().map(total).find(|t| *t == n || *t == 7).map(|t| usize::from(t != n))
        }
        k if k > HARD && k <= HARD + 10 => {
            let n = (k - HARD) as u8;
            rolls
                .iter()
                .find(|d| total(d) == n || total(d) == 7)
                .map(|d| usize::from(!(total(d) == n && d.0 == d.1)))
        }
        FIELD => Some(match comeout {
            3 | 4 | 9 | 10 | 11 => 0,
            2 | 12 => 1,
            _ => 2,
        }),
        SEVEN => Some(usize::from(comeout != 7)),
        ANY_CRAPS => Some(usize::from(![2, 3, 12].contains(&comeout))),
        TWO => Some(usize::from(comeout != 2)),
        THREE => Some(usize::from(comeout != 3)),
        ELEVEN => Some(usize::from(comeout != 11)),
        TWELVE => Some(usize::from(comeout != 12)),
        C_AND_E => Some(match comeout {
            2 | 3 | 12 => 0,
            11 => 1,
            _ => 2,
        }),
        _ => None,
    }
}

/// The class of its schedule a one-seed table's draw decided a kind into; none for a Craps bet a
/// capped sequence left undecided.
pub fn class(game: GameId, kind: u64, drawn: &Drawn) -> Option<usize> {
    use dt_kind::*;
    match (game, drawn) {
        (ROULETTE, Drawn::Pocket(p)) => Some(usize::from(kind >> p & 1 == 0)),
        (DRAGON_TIGER, Drawn::Cards { dragon, tiger }) => {
            let (d, t) = (i64::from(dragon.rank), i64::from(tiger.rank));
            Some(match kind {
                DRAGON | TIGER => {
                    let mine = if kind == DRAGON { d - t } else { t - d };
                    if mine > 0 {
                        0
                    } else if mine == 0 {
                        1
                    } else {
                        2
                    }
                }
                TIE => usize::from(d != t),
                SUITED_TIE => usize::from(!(d == t && dragon.suit == tiger.suit)),
                k => {
                    let j = (k & 0xff) as i64;
                    let mine = if k & DRAGON_BY != 0 { d - t } else { t - d };
                    usize::from(mine < j)
                }
            })
        }
        (CRAPS, Drawn::Rolls(rolls)) => craps_class(kind, rolls),
        (THE_WELL, Drawn::Water(w)) => Some(usize::from(u64::from(*w) < kind)),
        (HOLD_THE_LINE, Drawn::Out(level)) => Some(usize::from(u64::from(*level) <= kind)),
        (BACCARAT, Drawn::Baccarat(c)) => crate::baccarat::class(kind, c),
        _ => None,
    }
}

/// What a one-seed table's draw decided for one bet's kind, at the fair price.
pub fn decided(game: GameId, kind: u64, drawn: &Drawn) -> Decided {
    let Some((s, _)) = schedule(game, kind) else {
        return Decided::Push;
    };
    match class(game, kind, drawn) {
        None => Decided::Push,
        Some(i) => {
            let g = s.classes[i].fair;
            if g == Ratio::ZERO {
                Decided::Lose
            } else if g == Ratio::ONE {
                Decided::Push
            } else {
                Decided::Pays(g)
            }
        }
    }
}

/// The most and the least a set of bets on a one-seed table can return, in units: the most with
/// each win's last unit counted (so the cover always holds), the least with none (the saved
/// figure's `G`). Roulette, Dragon Tiger, The Well and Hold the Line walk every outcome. Craps and
/// Baccarat take each bet at its own most and least, which holds the cover and nets no hedge.
pub fn extremes(game: GameId, bets: &[Bet]) -> (u128, u128) {
    let mut outcomes: Vec<Drawn> = Vec::new();
    match game {
        ROULETTE => outcomes.extend((0..=36).map(Drawn::Pocket)),
        DRAGON_TIGER => {
            for a in 0..52u128 {
                for b in 0..52u128 {
                    outcomes.push(Drawn::Cards {
                        dragon: card_at(a),
                        tiger: card_at(b),
                    });
                }
            }
        }
        THE_WELL => outcomes.extend((0..=20).map(Drawn::Water)),
        HOLD_THE_LINE => outcomes.extend((2..=7).map(Drawn::Out)),
        CRAPS | BACCARAT => {
            let (mut most, mut least) = (0u128, 0u128);
            for bet in bets {
                let Some((s, _)) = schedule(game, bet.kind) else {
                    continue;
                };
                let top = s.top();
                most += top.ceil_of(bet.amount).max(bet.amount);
                // A capped Craps sequence pushes, so a Craps bet's least is at most its stake.
                let bottom = s
                    .classes
                    .iter()
                    .map(|c| c.fair)
                    .fold(Ratio::whole(u128::MAX >> 64), |m, g| if g.le(m) { g } else { m });
                let floor = bottom.of(bet.amount).0;
                least += if game == CRAPS { floor.min(bet.amount) } else { floor };
            }
            return (most, least);
        }
        _ => return (0, 0),
    }
    outcomes
        .iter()
        .map(|drawn| {
            let (mut most, mut least) = (0u128, 0u128);
            for bet in bets {
                match decided(game, bet.kind, drawn) {
                    Decided::Pays(p) => {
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
        })
        .fold((0, u128::MAX), |(m, l), (a, b)| (m.max(a), l.min(b)))
}

/// Whether a bet's kind is one of the game's.
pub fn valid_kind(game: GameId, kind: u64) -> bool {
    match game {
        BLACKJACK | SPRINT => kind == 0,
        _ => schedule(game, kind).is_some(),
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
