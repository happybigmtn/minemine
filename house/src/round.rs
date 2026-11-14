//! One casino round as pure functions: a book's quote at acceptance, the round's draw from its
//! seed, and its settlement by the engine's rules (`docs/build/HOUSE-API.md`, "A round"). This is
//! the engine seam the chain runs and the page runs through WebAssembly; nothing else settles a
//! casino book.
//!
//! - **The quote** (frozen at acceptance): the book's stake, its maximum profit over every outcome
//!   (correlated bets netted: Red and Black together risk nothing on 1 to 36), and its expected
//!   cost C = the sum of each bet's stake times its exact edge, as whole units and a remainder in
//!   10^-18 of a unit, rounded down.
//! - **The draw**: Roulette's pocket is draw 0 of the round on 38; Dragon Tiger's two cards are
//!   the first two of a fresh 8-deck shoe shuffled by the seed (`deal`).
//! - **The settlement**: each bet's gross by the engine's rule, the stake included.

use crate::draw::int;
use crate::games::{self, Bet, Target, DRAGON_TIGER, LEAST_BET, MOST_BETS, QUANTUM, ROULETTE};
use mine_core::Hash;
use mine_edge_rules::american_roulette::{Pocket, Round as Spin};
use mine_edge_rules::card::Card;
use mine_edge_rules::dragon_tiger::{self, Round as Deal};
use mine_kernel::num::{div_rem_wide, mul_wide};
use mine_kernel::GameId;

/// 10^18: the scale of C's remainder.
pub const SCALE: u128 = 1_000_000_000_000_000_000;

/// A book's quote, frozen when the kernel accepts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    /// All its bets' stakes.
    pub stake: u128,
    /// The most it can win, net, over every outcome.
    pub max_profit: u128,
    /// Its expected cost C in whole units, rounded down.
    pub cost: u128,
    /// The rest of C in 10^-18 of a unit, rounded down.
    pub cost_frac: u128,
}

/// What a round drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// Roulette's pocket.
    Pocket(Pocket),
    /// Dragon Tiger's two cards.
    Cards(Deal),
}

/// A settled round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    /// What was drawn, as bytes: Roulette's pocket index (0 to 36, 37 for 00); Dragon Tiger's
    /// Dragon rank and suit, then Tiger's.
    pub outcome: Vec<u8>,
    /// What each bet returns, the stake included, in the book's order.
    pub returns: Vec<u128>,
}

impl Settled {
    /// What the book returns in all.
    pub fn returned(&self) -> u128 {
        self.returns.iter().sum()
    }
}

/// The book's bets checked, with each one's target: a known game, 1 to `MOST_BETS` bets, no id
/// twice, each at least `LEAST_BET` and a whole number of `QUANTUM`.
pub fn targets(game: GameId, bets: &[Bet]) -> Result<Vec<Target>, &'static str> {
    if !games::GAMES.contains(&game) {
        return Err("house/no-such-game");
    }
    if bets.is_empty() || bets.len() > MOST_BETS {
        return Err("house/bets");
    }
    let mut seen: Vec<u64> = bets.iter().map(|b| b.kind).collect();
    seen.sort_unstable();
    if seen.windows(2).any(|w| w[0] == w[1]) {
        return Err("house/bet-twice");
    }
    bets.iter()
        .map(|b| {
            if b.amount < LEAST_BET || b.amount % QUANTUM != 0 {
                return Err("house/stake");
            }
            games::target(game, b.kind).ok_or("house/no-such-bet")
        })
        .collect()
}

/// Every outcome class of a game, one representative draw each: what a book's gross can depend on.
fn classes(game: GameId) -> Vec<Drawn> {
    match game {
        ROULETTE => (0..38)
            .map(|i| Drawn::Pocket(Pocket::from_index(i)))
            .collect(),
        // Dragon higher, Tiger higher, equal ranks of two suits, equal ranks of one suit.
        DRAGON_TIGER => {
            let c = |rank, suit| Card { rank, suit };
            [(2, 0, 1, 0), (1, 0, 2, 0), (1, 0, 1, 1), (1, 0, 1, 0)]
                .into_iter()
                .map(|(a, s, b, t)| {
                    Drawn::Cards(Deal {
                        dragon: c(a, s),
                        tiger: c(b, t),
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// One bet's gross on a draw, by the engine's rule.
fn gross(t: Target, amount: u128, drawn: &Drawn) -> u128 {
    match (t, drawn) {
        (Target::Roulette(b), Drawn::Pocket(p)) => {
            amount * u128::from(Spin { number: *p }.return_multiple(b))
        }
        (Target::DragonTiger(b), Drawn::Cards(d)) => dragon_tiger::settlement(b, amount, *d).gross,
        _ => 0,
    }
}

/// A book's quote: refused whole if any bet is.
pub fn quote(game: GameId, bets: &[Bet]) -> Result<Quote, &'static str> {
    let targets = targets(game, bets)?;
    let stake: u128 = bets.iter().map(|b| b.amount).sum();
    let max_profit = classes(game)
        .iter()
        .map(|d| {
            let g: u128 = targets
                .iter()
                .zip(bets)
                .map(|(t, b)| gross(*t, b.amount, d))
                .sum();
            g.saturating_sub(stake)
        })
        .max()
        .unwrap_or(0);
    // C = sum of amount x num / den over a common denominator, exactly.
    let laws: Vec<_> = targets.iter().map(|t| games::law_of(*t).edge).collect();
    let den = laws.iter().fold(1u128, |d, e| d / gcd(d, e.den) * e.den);
    let num: u128 = laws
        .iter()
        .zip(bets)
        .map(|(e, b)| b.amount * e.num * (den / e.den))
        .sum();
    let (cost, rest) = (num / den, num % den);
    let (hi, lo) = mul_wide(rest, SCALE);
    let cost_frac = div_rem_wide(hi, lo, den).map_or(0, |(q, _)| q);
    Ok(Quote {
        stake,
        max_profit,
        cost,
        cost_frac,
    })
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The card at position `x` of an ordered 8-deck shoe: rank `x mod 13 + 1`, suit
/// `(x div 13) mod 4`.
pub fn card_at(x: u128) -> Card {
    Card {
        rank: (x % 13) as u8 + 1,
        suit: ((x / 13) % 4) as u8,
    }
}

/// The first `n` cards of a fresh shoe of `decks` decks shuffled by the seed: the `i`-th is the
/// draw `int(52 x decks - i)` among the positions not yet taken, in order.
pub fn deal(seed: &Hash, round: u64, decks: u128, n: u32) -> Vec<Card> {
    let mut taken: Vec<u128> = Vec::new();
    let mut out = Vec::new();
    for i in 0..n {
        let mut x = int(seed, round, i, 52 * decks - u128::from(i));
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

/// What round `round` of a game draws from its seed.
pub fn draw(game: GameId, seed: &Hash, round: u64) -> Option<Drawn> {
    match game {
        ROULETTE => Some(Drawn::Pocket(Pocket::from_index(
            int(seed, round, 0, 38) as u8
        ))),
        DRAGON_TIGER => {
            let cards = deal(seed, round, 8, 2);
            Some(Drawn::Cards(Deal {
                dragon: cards[0],
                tiger: cards[1],
            }))
        }
        _ => None,
    }
}

/// The outcome's bytes.
pub fn outcome_bytes(drawn: &Drawn) -> Vec<u8> {
    match drawn {
        Drawn::Pocket(p) => vec![p.index()],
        Drawn::Cards(d) => vec![d.dragon.rank, d.dragon.suit, d.tiger.rank, d.tiger.suit],
    }
}

/// A book settled on a draw.
pub fn settle(game: GameId, bets: &[Bet], drawn: &Drawn) -> Option<Settled> {
    let targets = targets(game, bets).ok()?;
    Some(Settled {
        outcome: outcome_bytes(drawn),
        returns: targets
            .iter()
            .zip(bets)
            .map(|(t, b)| gross(*t, b.amount, drawn))
            .collect(),
    })
}

/// A whole round: its draw from the seed, and the book settled on it.
pub fn play(game: GameId, round: u64, bets: &[Bet], seed: &Hash) -> Option<Settled> {
    settle(game, bets, &draw(game, seed, round)?)
}
