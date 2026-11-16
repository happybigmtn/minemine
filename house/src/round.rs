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
        // A bet with lightning: its table must be the game's, and its top return is held to
        // `TOP_RETURN` after the largest multiple (`docs/design/LIGHTNING.md`, "The limits").
        if let Some(t) = g.temper(b.kind) {
            // The round's strikes, one per table, are written behind a count of one byte: a game
            // with more tables than that could open rounds whose leaves do not decode.
            if g.tempers().len() > crate::rules::MAX_TEMPERS {
                return Err("house/lightning");
            }
            let l = g.tempers().get(t).ok_or("house/lightning")?;
            if !l.well_formed() || matches!(g.sharing(), crate::rules::Sharing::Ladder { .. }) {
                return Err("house/lightning");
            }
            if crate::rules::top_struck(entry.pays, l) > TOP_RETURN {
                return Err("house/top-return");
            }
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
    } = struck_worst(g, bets, stake, g.worst(bets).ok_or("house/stake")?).ok_or("house/stake")?;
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
    // A long shot by its top return after its table's largest multiple: a struck side of a few
    // marks is one though its plain pay is not.
    let long = bets.iter().any(|b| {
        cat.iter().any(|e| {
            e.kind == b.kind
                && match g.temper(b.kind).and_then(|t| g.tempers().get(t)) {
                    Some(l) => crate::rules::top_struck(e.pays, l) > LONG_RETURN,
                    None => e.pays + 1 > LONG_RETURN,
                }
        })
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

/// The largest multiple each bet of a book may be struck with: 1 for a calm bet.
fn largest(g: &dyn Game, bets: &[Bet]) -> Vec<u32> {
    let tempers = g.tempers();
    bets.iter()
        .map(|b| {
            g.temper(b.kind)
                .and_then(|t| tempers.get(t))
                .map_or(1, |l| l.largest())
        })
        .collect()
}

/// The worst case once lightning is counted: with every table struck at its largest multiple
/// (`docs/design/LIGHTNING.md`, "The limits"; A1 to A4 reserve it). For a round of one draw it is
/// the most over the game's outcomes of what the book returns with every winning bet so struck;
/// for a round of many steps, whose returns no outcome list gives, a bound: the largest multiple
/// in the book times the most it may return unstruck. A book with no lightning keeps its worst.
pub fn struck_worst(g: &dyn Game, bets: &[Bet], stake: u128, w: Worst) -> Option<Worst> {
    let most = largest(g, bets);
    let top = most.iter().copied().max().unwrap_or(1);
    if top <= 1 {
        return Some(w);
    }
    let outcomes = g.outcomes();
    let max_profit = if outcomes.is_empty() {
        w.most_stake
            .checked_add(w.max_profit)?
            .checked_mul(u128::from(top))?
            .checked_sub(stake)?
    } else {
        let mut best = 0u128;
        for o in &outcomes {
            let returns = strike_returns(bets, &most, g.settle(bets, o)?)?;
            let gross = returns.iter().try_fold(0u128, |a, r| a.checked_add(*r))?;
            best = best.max(gross.saturating_sub(stake));
        }
        best
    };
    Some(Worst {
        most_stake: w.most_stake,
        max_profit: max_profit.max(w.max_profit),
    })
}

/// Each bet's return with its strike: a bet that wins ([`crate::rules::wins`]) returns `strike[i]`
/// times what it would have; the rest return what they would have. `strike` is one multiple per
/// bet, in the book's order.
pub fn strike_returns(bets: &[Bet], strike: &[u32], returns: Vec<u128>) -> Option<Vec<u128>> {
    if bets.len() != returns.len() || strike.len() != bets.len() {
        return None;
    }
    bets.iter()
        .zip(strike)
        .zip(returns)
        .map(|((b, m), r)| {
            if *m > 1 && crate::rules::wins(b.amount, r) {
                r.checked_mul(u128::from(*m))
            } else {
                Some(r)
            }
        })
        .collect()
}

/// Each bet's multiple from a round's strikes (one per table of the game's tempers, as
/// `draw::strikes` gives them): its table's, or 1 for a calm bet or a round with no strikes.
pub fn multiples(g: &dyn Game, bets: &[Bet], strikes: &[u32]) -> Vec<u32> {
    bets.iter()
        .map(|b| {
            g.temper(b.kind)
                .and_then(|t| strikes.get(t))
                .copied()
                .unwrap_or(1)
        })
        .collect()
}

/// Whether any bet of a book plays under a lightning table: its round's strikes are drawn and
/// kept.
pub fn has_lightning(g: &dyn Game, bets: &[Bet]) -> bool {
    bets.iter().any(|b| g.temper(b.kind).is_some())
}

/// A book settled on a drawn outcome with its round's strikes (`draw::strikes`), by its game's
/// rule: what the chain pays a book with lightning, and what the page and anyone holding the seed
/// work out again.
pub fn settle_struck(
    g: &dyn Game,
    bets: &[Bet],
    outcome: &[u8],
    strikes: &[u32],
) -> Option<Settled> {
    let s = settle_by(g, bets, outcome)?;
    Some(Settled {
        returns: strike_returns(bets, &multiples(g, bets, strikes), s.returns)?,
        outcome: s.outcome,
    })
}

/// A book's quote at a game of this build.
pub fn quote(game: GameId, bets: &[Bet]) -> Result<Quote, &'static str> {
    quote_by(games::game(game).ok_or("house/no-such-game")?, bets)
}

/// What a shared book can return on each final outcome and each declared intermediate case, its
/// stake included. The kernel sums these in order over accepted books to reserve the exposure.
pub fn returns_on(g: &dyn Game, bets: &[Bet]) -> Option<Vec<u128>> {
    check(g, bets).ok()?;
    let outcomes = g.outcomes();
    if outcomes.is_empty() {
        return None;
    }
    // With every table struck at its largest multiple: the books of a shared round share one
    // strike, so the sum of these is what they can win together at worst.
    let most = largest(g, bets);
    let mut returns: Vec<u128> = outcomes
        .iter()
        .map(|o| {
            strike_returns(bets, &most, g.settle(bets, o)?)?
                .iter()
                .try_fold(0u128, |a, r| a.checked_add(*r))
        })
        .collect::<Option<_>>()?;
    returns.extend(g.shared_prefix_returns(bets)?);
    Some(returns)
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
    open_struck(g, round, bets, seed, &[])
}

/// A round's first step with its strikes (`draw::strikes`), which its draws carry; the returns
/// of a step that ends the round are the game's, before the strike is applied.
pub fn open_struck(
    g: &dyn Game,
    round: u64,
    bets: &[Bet],
    seed: &Hash,
    strikes: &[u32],
) -> Option<Step> {
    check(g, bets).ok()?;
    g.open(bets, &mut Draws::new(*seed, round, 0).with_strikes(strikes))
}

/// A whole round of one draw at a game of this build: its draw from the seed, and the book
/// settled on it. `None` for a book that does not check or a round that does not end at once.
pub fn play(game: GameId, round: u64, bets: &[Bet], seed: &Hash) -> Option<Settled> {
    play_by(games::game(game)?, round, bets, seed)
}

/// A whole round of one draw by a game's rules, as the chain plays it: its strikes drawn from the
/// seed if any bet has lightning, its draw, and the book settled on it with the strikes applied.
/// With the strikes it drew.
pub fn play_struck(
    g: &dyn Game,
    round: u64,
    bets: &[Bet],
    seed: &Hash,
) -> Option<(Settled, Vec<u32>)> {
    let strikes = if has_lightning(g, bets) {
        crate::draw::strikes(seed, round, g.tempers())
    } else {
        Vec::new()
    };
    match open_struck(g, round, bets, seed, &strikes)? {
        Step::Done { outcome, returns } => {
            let returns = strike_returns(bets, &multiples(g, bets, &strikes), returns)?;
            Some((Settled { outcome, returns }, strikes))
        }
        Step::Open { .. } => None,
    }
}

/// [`play`] by a game's rules.
pub fn play_by(g: &dyn Game, round: u64, bets: &[Bet], seed: &Hash) -> Option<Settled> {
    play_struck(g, round, bets, seed).map(|(s, _)| s)
}

/// The registry's game, or the refusal.
pub fn rules(registry: &Registry, game: GameId) -> Result<&'static dyn Game, &'static str> {
    registry.get(game).ok_or("house/no-such-game")
}
