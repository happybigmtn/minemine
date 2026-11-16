//! Jackpot pools (`docs/build/CASINO-SPEC.md`, Revision 4, "Jackpot pools";
//! `docs/build/HOUSE-API.md`, "Jackpot pools"; the must-hit rule of `docs/design/SLOTS-STUDY.md`
//! section 5.10).
//!
//! - **Apart from the house.** A pool is a rule-bound account of its game's own. It is not house
//!   cash, not equity, capacity, a tier or a daily close; the house never pays into it or out of
//!   it, and A1 to A4 and the 1,000-times cap govern only what the house itself can owe.
//! - **Fed by a fixed published fraction.** A book at a game with a pool pays, on top of its stake,
//!   the feed `stake x feed_bps / 10,000`, exactly. The feed is not house income and carries no
//!   expected cost: all of it returns to players through the pool, so it earns no EDGE, and the
//!   book's C is computed on its stake, the rest. Of each feed, `reserve_bps` goes to a reserve
//!   that starts the next pool; the rest, `delta`, goes to the pool on show.
//! - **Must-hit, with no hidden threshold.** When a book settles, it wins the pool with chance
//!   `delta / (ceiling - balance)`, drawn by the house layer from the round's seed through the
//!   chain's draw interface; once `delta` reaches the gap the win is certain. So the pool is won
//!   before it passes its ceiling, the winning level is uniform between the start and the ceiling
//!   (the chances telescope), every unit fed has the same claim, and the chance on the next book is
//!   a public fraction of public figures. A game's rules may also say an outcome lights the pool
//!   (a book that shows it wins the pool outright). A win pays the pool with the book's own `delta`
//!   and never more than the pool holds; the next pool starts from the reserve, at most `start`.
//! - **When the game ends** (its flag off and none of its books open), the pool and its reserve go
//!   by the pool's published rule: a final draw among its last players, weighted by what each fed,
//!   or into another game's pool's reserve. A roll goes only into a pool that exists at a game that
//!   is on (one that can pay it on); when its target has no pool or is off, the pool ends by the
//!   final draw among its own last players instead ([`end_route`]). A pool with nobody to draw
//!   and nowhere to roll (a reserve rolled into a game with no books yet that then ended) is kept,
//!   whole, as its game's next pool's start, and is not due. Never to the house or the team.
//! - **Conservation.** For every pool `balance + reserve + won + ended = fed + rolled_in`, and the
//!   kernel's sum of all MINE counts every pool and every feed locked in an open book.

use crate::effect::{Effect, Refusal};
use crate::input::JackpotDraw;
use crate::num::{add, Amount};
use crate::state::{HouseRound, JackpotPool, PoolEnd, PoolTerms, State};
use crate::types::{AccountId, GameId};

/// The scale of a pool's fractions: basis points.
pub const BPS: u128 = 10_000;

/// The most a feed may be: 10% of the stake.
pub const MOST_FEED_BPS: u16 = 1_000;

/// How many of the books that last fed a pool it keeps, for an end by draw.
pub const LAST: usize = 16;

/// Whether a pool's terms are ones a pool may have: a feed above zero and at most
/// `MOST_FEED_BPS`, a reserve share below the whole, and a start below the ceiling.
pub fn terms_ok(t: &PoolTerms) -> bool {
    t.feed_bps > 0
        && t.feed_bps <= MOST_FEED_BPS
        && u128::from(t.reserve_bps) < BPS
        && t.ceiling > 0
        && t.start < t.ceiling
}

/// The feed a book of stake `stake` pays its game's pool: `stake x feed_bps / 10,000`, if that is
/// a whole number of units (it is for every stake of whole hundredths of a MINE).
pub fn feed_of(t: &PoolTerms, stake: Amount) -> Option<Amount> {
    let x = stake.checked_mul(u128::from(t.feed_bps))?;
    (x % BPS == 0).then_some(x / BPS)
}

/// A feed split into what goes to the pool on show (`delta`) and what goes to the reserve.
pub fn parts(t: &PoolTerms, feed: Amount) -> (Amount, Amount) {
    // feed x reserve_bps cannot overflow for a feed of any book (at most a tenth of the supply).
    let reserve = feed.saturating_mul(u128::from(t.reserve_bps)) / BPS;
    (feed - reserve, reserve)
}

/// The exact chance that a book feeding `delta` to the pool wins it now, as (numerator,
/// denominator): `delta / (ceiling - balance)`, or one once `delta` reaches the gap.
pub fn chance(pool: &JackpotPool, delta: Amount) -> (Amount, Amount) {
    let gap = pool.terms.ceiling.saturating_sub(pool.balance);
    if delta >= gap {
        (1, 1)
    } else {
        (delta, gap)
    }
}

/// What the house layer must draw for a book that feeds `delta`: uniform on `[0, n)`, the book
/// winning below `delta`; `None` when the win is certain and nothing need be drawn.
pub fn draw_range(pool: &JackpotPool, delta: Amount) -> Option<Amount> {
    let gap = pool.terms.ceiling.saturating_sub(pool.balance);
    (delta < gap).then_some(gap)
}

/// The house layer gives a game's pool its terms, from the game's rules module: once. A pool's
/// terms never change; the same terms again change nothing.
pub(crate) fn open(s: &mut State, game: GameId, terms: PoolTerms) -> Result<(), Refusal> {
    if crate::house::game_bit(game).is_none() || !terms_ok(&terms) {
        return Err(Refusal::HousePool);
    }
    if let PoolEnd::Roll(to) = terms.end {
        if to == game || crate::house::game_bit(to).is_none() {
            return Err(Refusal::HousePool);
        }
    }
    match s.house_pools.get(&game) {
        Some(p) if p.terms == terms => Ok(()),
        Some(_) => Err(Refusal::HousePool),
        None => {
            s.house_pools.insert(
                game,
                JackpotPool {
                    terms,
                    balance: 0,
                    reserve: 0,
                    fed: 0,
                    rolled_in: 0,
                    won: 0,
                    ended: 0,
                    wins: 0,
                    last: Vec::new(),
                },
            );
            Ok(())
        }
    }
}

/// The feed a book at `game` of stake `stake` must carry: its pool's, or zero at a game with
/// none. `Err` if `feed` is not it.
pub(crate) fn check_feed(
    s: &State,
    game: GameId,
    stake: Amount,
    feed: Amount,
) -> Result<(), Refusal> {
    let want = match s.house_pools.get(&game) {
        None => Some(0),
        Some(p) => feed_of(&p.terms, stake).filter(|f| *f > 0),
    };
    if want == Some(feed) {
        Ok(())
    } else {
        Err(Refusal::HousePool)
    }
}

/// What a settling book does to its pool, worked out before anything changes: `None` for a book
/// that fed nothing. `Err` for a draw that is not the house layer's for this pool now.
pub(crate) fn judge(
    s: &State,
    round: &HouseRound,
    draw: Option<JackpotDraw>,
) -> Result<Option<(Amount, Amount, bool)>, Refusal> {
    if round.feed == 0 {
        return Ok(None);
    }
    let pool = s.house_pools.get(&round.game).ok_or(Refusal::HousePool)?;
    let d = draw.ok_or(Refusal::HousePool)?;
    // The house layer drew against the pool as it stands: any other level and the chance it
    // drew is not this pool's.
    if d.at != pool.balance {
        return Err(Refusal::HousePool);
    }
    let (delta, reserve) = parts(&pool.terms, round.feed);
    let win = match draw_range(pool, delta) {
        _ if d.lit => true,
        None => true,
        Some(n) if d.draw < n => d.draw < delta,
        Some(_) => return Err(Refusal::HousePool),
    };
    Ok(Some((delta, reserve, win)))
}

/// A settling book's feed into a pool, as [`judge`] found it (`delta`, the reserve's part, and
/// whether it wins): the pool after, and what the book won. The rule the kernel applies and the
/// house layer runs ahead of it to draw the next book of the same block against the right level.
pub fn next(
    pool: &mut JackpotPool,
    account: AccountId,
    feed: Amount,
    judged: (Amount, Amount, bool),
) -> Amount {
    let (delta, reserve, win) = judged;
    pool.fed = add(pool.fed, feed);
    pool.reserve = add(pool.reserve, reserve);
    pool.last.push((account, delta));
    if pool.last.len() > LAST {
        pool.last.remove(0);
    }
    if !win {
        pool.balance = add(pool.balance, delta);
        return 0;
    }
    // The pool with this book's own part; never more than the pool then holds.
    let won = add(pool.balance, delta);
    pool.won = add(pool.won, won);
    pool.wins += 1;
    // The next pool starts from the reserve, at most `start`.
    let start = pool.reserve.min(pool.terms.start);
    pool.reserve -= start;
    pool.balance = start;
    won
}

/// Whether a book feeding `delta` wins on draw `draw` (and `lit`, the game's own trigger), at the
/// pool as it stands: the house layer's half of [`judge`].
pub fn wins(pool: &JackpotPool, delta: Amount, draw: u128, lit: bool) -> bool {
    lit || draw_range(pool, delta).is_none_or(|_| draw < delta)
}

/// A settling book's feed goes into its pool, and wins it as [`judge`] found: what it won.
pub(crate) fn feed(
    s: &mut State,
    id: u64,
    round: &HouseRound,
    judged: (Amount, Amount, bool),
    fx: &mut Vec<Effect>,
) -> Amount {
    let Some(mut pool) = s.house_pools.get(&round.game).cloned() else {
        return 0;
    };
    let won = next(&mut pool, round.account, round.feed, judged);
    if won > 0 {
        s.credit_winnings(round.account, won);
    }
    fx.push(Effect::Jackpot {
        game: round.game,
        round: id,
        account: round.account,
        fed: round.feed,
        won,
        balance: pool.balance,
    });
    s.house_pools.insert(round.game, pool);
    won
}

/// The `pick` the house layer sends for a pool that rolls: no draw. It is past any end weight,
/// so if the pool's route has turned to a draw by the time it lands it is refused, never read
/// as a draw, and the end is found due again with a real draw.
pub const ROLL_PICK: Amount = Amount::MAX;

/// How a pool whose game ended goes out now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndRoute {
    /// A final draw among its last players.
    Draw,
    /// Into this game's pool's reserve.
    Roll(GameId),
}

/// How a game's pool would go out now: its roll, if it rolls into a pool that exists at a game
/// that is on; otherwise a final draw among its own last players, if it has any; otherwise
/// nowhere (`None`): it is kept as its game's next pool's start.
pub fn end_route(s: &State, game: GameId) -> Option<EndRoute> {
    let pool = s.house_pools.get(&game)?;
    if let PoolEnd::Roll(to) = pool.terms.end {
        if s.house_pools.contains_key(&to) && crate::house::is_on(s, to) {
            return Some(EndRoute::Roll(to));
        }
    }
    (end_weight(pool) > 0).then_some(EndRoute::Draw)
}

/// Whether a game's pool may end now: its game is off, none of its books is open, it holds
/// something, and it has somewhere to go ([`end_route`]).
pub fn may_end(s: &State, game: GameId) -> bool {
    !crate::house::is_on(s, game)
        && s.house_pools
            .get(&game)
            .is_some_and(|p| add(p.balance, p.reserve) > 0)
        && !s.house_rounds.values().any(|r| r.game == game)
        && end_route(s, game).is_some()
}

/// The total weight of a pool's last players, which an end by draw draws `pick` below.
pub fn end_weight(pool: &JackpotPool) -> Amount {
    pool.last.iter().fold(0, |a: Amount, (_, w)| add(a, *w))
}

/// The account a draw of `pick` below [`end_weight`] picks: each last player in proportion to
/// what it fed.
pub fn end_winner(pool: &JackpotPool, pick: Amount) -> Option<AccountId> {
    let mut at: Amount = 0;
    for (who, w) in &pool.last {
        at = add(at, *w);
        if pick < at {
            return Some(*who);
        }
    }
    None
}

/// A game that ended pays its pool out by its route ([`end_route`]): `pick` is the house layer's
/// draw below [`end_weight`] for an end by draw, and ignored for a roll.
pub(crate) fn end(
    s: &mut State,
    game: GameId,
    pick: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !may_end(s, game) {
        return Err(Refusal::HousePool);
    }
    let mut pool = s
        .house_pools
        .get(&game)
        .cloned()
        .ok_or(Refusal::HousePool)?;
    let total = add(pool.balance, pool.reserve);
    let (to, rolled) = match end_route(s, game).ok_or(Refusal::HousePool)? {
        EndRoute::Draw => {
            if pick >= end_weight(&pool) {
                return Err(Refusal::HousePool);
            }
            let who = end_winner(&pool, pick).ok_or(Refusal::HousePool)?;
            s.credit_winnings(who, total);
            (Some(who), None)
        }
        EndRoute::Roll(target) => {
            let mut t = s
                .house_pools
                .get(&target)
                .cloned()
                .ok_or(Refusal::HousePool)?;
            t.reserve = add(t.reserve, total);
            t.rolled_in = add(t.rolled_in, total);
            s.house_pools.insert(target, t);
            (None, Some(target))
        }
    };
    pool.balance = 0;
    pool.reserve = 0;
    pool.ended = add(pool.ended, total);
    pool.last.clear();
    s.house_pools.insert(game, pool);
    fx.push(Effect::JackpotEnded {
        game,
        amount: total,
        to,
        rolled,
    });
    Ok(())
}
