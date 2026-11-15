//! A casino round as pure functions over any game's rules (`rules::Game`): a book checked and
//! quoted at acceptance, its steps drawn from their seeds, its settlement
//! (`docs/build/HOUSE-API.md`, "A round"). This is the engine seam the chain runs and the page
//! runs through WebAssembly; nothing else settles a casino book.
//!
//! - **The check**, the same for every game: 1 to `MOST_BETS` bets of the game's catalogue, no id
//!   twice, each a whole number of `QUANTUM` from `LEAST_BET`, none and not all together over
//!   `MOST_STAKE` (the whole supply), and no bet whose top return passes `TOP_RETURN`. Sums are
//!   checked; nothing a player sends can overflow or panic (CASINO-GRILL finding 2).
//! - **The quote** (frozen at acceptance): the stake, the worst case (`rules::Worst`), the C
//!   credited now (`rules::Charge`s summed exactly, as whole units and a remainder in 10^-18 of a
//!   unit, rounded down), and whether a bet is a long shot (over `LONG_RETURN`).
//! - **A step**: the rules' first or later step from that step's draws.

use crate::draw::Draws;
use crate::games::{self, Bet, Registry, LEAST_BET, MOST_BETS, MOST_STAKE, QUANTUM};
use crate::rules::{Charge, Game, Step, Worst};
use mine_core::Hash;
use mine_kernel::house::{LONG_RETURN, TOP_RETURN};
use mine_kernel::num::{div_rem_wide, mul_wide};
use mine_kernel::GameId;

/// 10^18: the scale of C's remainder.
pub const SCALE: u128 = 1_000_000_000_000_000_000;

/// A book's quote, frozen when the kernel accepts it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    /// All its bets' stakes.
    pub stake: u128,
    /// The most its stake may grow to.
    pub most_stake: u128,
    /// The most it can win, net, over every path.
    pub max_profit: u128,
    /// C credited at acceptance, whole units, rounded down.
    pub cost: u128,
    /// The rest of it in 10^-18 of a unit, rounded down.
    pub cost_frac: u128,
    /// Whether a bet's top return is above `LONG_RETURN` times its stake.
    pub long: bool,
    /// What it pays its game's jackpot pool on top of the stake: the pool's exact feed of it, or
    /// zero at a game with no pool. It earns no EDGE.
    pub feed: u128,
}

/// A settled round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    /// What was drawn and shown, as bytes (each game's rules say how).
    pub outcome: Vec<u8>,
    /// What each bet returns, the stake included, in the book's order.
    pub returns: Vec<u128>,
}

impl Settled {
    /// What the book returns in all.
    pub fn returned(&self) -> u128 {
        self.returns.iter().fold(0u128, |a, r| a.saturating_add(*r))
    }

    /// The same, returning at most `most` in all: each bet keeps its return in the book's order
    /// until the most is reached. What a round whose game's worst case a path passed settles at.
    pub fn held_to(self, most: u128) -> Settled {
        let mut left = most;
        let returns = self
            .returns
            .iter()
            .map(|r| {
                let r = (*r).min(left);
                left -= r;
                r
            })
            .collect();
        Settled {
            outcome: self.outcome,
            returns,
        }
    }
}

/// A book checked against its game, by the rules every game shares; its stake on success.
pub fn check(g: &dyn Game, bets: &[Bet]) -> Result<u128, &'static str> {
    if bets.is_empty() || bets.len() > MOST_BETS {
        return Err("house/bets");
    }
    let mut seen: Vec<u64> = bets.iter().map(|b| b.kind).collect();
    seen.sort_unstable();
    if seen.windows(2).any(|w| w[0] == w[1]) {
        return Err("house/bet-twice");
    }
    let cat = g.catalogue();
    let mut stake: u128 = 0;
    for b in bets {
        if b.amount < LEAST_BET || b.amount % QUANTUM != 0 || b.amount > MOST_STAKE {
            return Err("house/stake");
        }
        let entry = cat
            .iter()
            .find(|e| e.kind == b.kind)
            .ok_or("house/no-such-bet")?;
        if entry.pays >= TOP_RETURN {
            return Err("house/top-return");
        }
        stake = stake
            .checked_add(b.amount)
            .filter(|s| *s <= MOST_STAKE)
            .ok_or("house/stake")?;
    }
    Ok(stake)
}

/// C of a list of charges, exactly: whole units and a remainder in 10^-18 of a unit, both
/// rounded down. `None` only past 128 bits, which no checked book reaches.
pub fn cost_of(charges: &[Charge]) -> Option<(u128, u128)> {
    // Each charge's whole part and its remainder over its own denominator; the remainders are
    // then summed over their least common denominator, and the total floored once.
    let mut whole: u128 = 0;
    let mut den: u128 = 1;
    for c in charges {
        if c.edge.den == 0 {
            return None;
        }
        den = den
            .checked_div(gcd(den, c.edge.den))?
            .checked_mul(c.edge.den)?;
    }
    let mut rest: u128 = 0;
    for c in charges {
        let (hi, lo) = mul_wide(c.amount, c.edge.num);
        let (q, r) = div_rem_wide(hi, lo, c.edge.den)?;
        whole = whole.checked_add(q)?;
        // r < den_i, so r x (den / den_i) < den.
        rest = rest.checked_add(r.checked_mul(den / c.edge.den)?)?;
    }
    whole = whole.checked_add(rest / den)?;
    let (hi, lo) = mul_wide(rest % den, SCALE);
    let frac = div_rem_wide(hi, lo, den)?.0;
    Some((whole, frac))
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A book's quote by its game's rules: refused whole if any bet is.
pub fn quote_by(g: &dyn Game, bets: &[Bet]) -> Result<Quote, &'static str> {
    let stake = check(g, bets)?;
    let Worst {
        most_stake,
        max_profit,
    } = g.worst(bets).ok_or("house/stake")?;
    if most_stake < stake
        || most_stake > MOST_STAKE
        || most_stake
            .checked_mul(TOP_RETURN - 1)
            .is_none_or(|t| max_profit > t)
    {
        return Err("house/stake");
    }
    let (cost, cost_frac) = cost_of(&g.charges(bets)).ok_or("house/stake")?;
    let cat = g.catalogue();
    let long = bets.iter().any(|b| {
        cat.iter()
            .any(|e| e.kind == b.kind && e.pays + 1 > LONG_RETURN)
    });
    let feed = match g.jackpot() {
        None => 0,
        Some(t) => mine_kernel::jackpot::feed_of(&t, stake).ok_or("house/stake")?,
    };
    Ok(Quote {
        stake,
        most_stake,
        max_profit,
        cost,
        cost_frac,
        long,
        feed,
    })
}

/// A book's quote at a game of this build.
pub fn quote(game: GameId, bets: &[Bet]) -> Result<Quote, &'static str> {
    quote_by(games::game(game).ok_or("house/no-such-game")?, bets)
}

/// What a book of a shared round returns on each outcome of its game's one draw, its stake
/// included, in the order of [`Game::outcomes`]: what the kernel sums over the books it accepts
/// to work out the round's exposure (`TxBody::HouseBet::returns`). `None` for a game of more
/// than one draw, or a book that does not check.
pub fn returns_on(g: &dyn Game, bets: &[Bet]) -> Option<Vec<u128>> {
    check(g, bets).ok()?;
    let outcomes = g.outcomes();
    if outcomes.is_empty() {
        return None;
    }
    outcomes
        .iter()
        .map(|o| {
            g.settle(bets, o)?
                .iter()
                .try_fold(0u128, |a, r| a.checked_add(*r))
        })
        .collect()
}

/// The exposure of books that watch one outcome together, as the kernel holds it when they
/// joined in this order: the most, over each book as it joined, that all the books so far can
/// win, net, over every outcome of the game's one draw (a book that hedges the others never
/// lowers it). `None` for a game of more than one draw or a book that does not check.
pub fn exposure(g: &dyn Game, books: &[&[Bet]]) -> Option<u128> {
    let (mut staked, mut sums, mut most) = (0u128, Vec::new(), 0u128);
    for b in books {
        let returns = returns_on(g, b)?;
        staked = staked.checked_add(check(g, b).ok()?)?;
        sums.resize(returns.len(), 0u128);
        for (sum, r) in sums.iter_mut().zip(&returns) {
            *sum = sum.checked_add(*r)?;
        }
        let worst = sums.iter().map(|r| r.saturating_sub(staked)).max()?;
        most = most.max(worst);
    }
    Some(most)
}

/// A book settled on a drawn outcome, by its game's rule: the rules take the outcome as input.
pub fn settle_by(g: &dyn Game, bets: &[Bet], outcome: &[u8]) -> Option<Settled> {
    check(g, bets).ok()?;
    Some(Settled {
        outcome: outcome.to_vec(),
        returns: g.settle(bets, outcome)?,
    })
}

/// A book settled on an outcome, at a game of this build.
pub fn settle(game: GameId, bets: &[Bet], outcome: &[u8]) -> Option<Settled> {
    settle_by(games::game(game)?, bets, outcome)
}

/// A round's first step, from the seed of the view after its book's block.
pub fn open_by(g: &dyn Game, round: u64, bets: &[Bet], seed: &Hash) -> Option<Step> {
    check(g, bets).ok()?;
    g.open(bets, &mut Draws::new(*seed, round, 0))
}

/// A whole round of one draw at a game of this build: its draw from the seed, and the book
/// settled on it. `None` for a book that does not check or a round that does not end at once.
pub fn play(game: GameId, round: u64, bets: &[Bet], seed: &Hash) -> Option<Settled> {
    match open_by(games::game(game)?, round, bets, seed)? {
        Step::Done { outcome, returns } => Some(Settled { outcome, returns }),
        Step::Open { .. } => None,
    }
}

/// The registry's game, or the refusal.
pub fn rules(registry: &Registry, game: GameId) -> Result<&'static dyn Game, &'static str> {
    registry.get(game).ok_or("house/no-such-game")
}
