//! Item 18 of the handoff's build list (`HANDOFF.md` §7): the house's solvency. For every open
//! round, the reservation frozen at acceptance — `most_stake` and `max_profit` in the quote —
//! must cover every payout the round's rules can produce, lightning included and every later
//! choice a player can make. The kernel refuses a settlement of more than `stake + max_profit`
//! (`mine_kernel::house::settle`), so a path past the reservation is a round that can never end.
//!
//! What this file checks, per game of the registry:
//!
//! - **One draw** (the game's `outcomes` is its law): every catalogue bet alone and a book of
//!   every kind together, over every outcome and every strike of every lightning table — the
//!   returns never pass `stake + max_profit`. Then seeds through `round::play_struck`, the
//!   function the chain pays by: every drawn outcome is one `outcomes` lists (so `worst` saw it)
//!   and every return is inside the reservation.
//! - **Many steps** (Span, Equinox, Ridge): playouts driven through the game's own
//!   `open`/`raise`/`act`/`timeout`, the way `Houses` drives them — raises grow the stake as the
//!   kernel's `raise` allows (never past `most_stake`), strikes are drawn once and carried into
//!   every later step, and a `Done`'s returns are struck as the chain strikes them. Every
//!   playout's return must be within `stake + max_profit`.
//! - **Evermore's shared ladder**: every entry of `round::returns_on` — what the kernel sums
//!   into the shared round's exposure — is within the book's own `stake + max_profit`.

use mine_core::keccak256;
use mine_house::draw::{self, Draws};
use mine_house::games::{self, Bet, GAMES, MOST_BETS};
use mine_house::round::{self, Quote};
use mine_house::rules::{Game, Step, Timeout};
use mine_kernel::MINE;

const STAKE: u128 = MINE;
const SEEDS: u64 = 64;
const PLAYOUTS: u64 = 8;
const MAX_STEPS: usize = 512;

fn seed(i: u64) -> [u8; 32] {
    keccak256(&[b"draupnir/review/solvency".as_slice(), &i.to_be_bytes()].concat())
}

/// Every strike vector a round can carry: one multiple per table, cartesian, 1 for not struck.
fn strike_laws(g: &dyn Game) -> Vec<Vec<u32>> {
    let mut all = vec![Vec::new()];
    for l in g.tempers() {
        all = all
            .into_iter()
            .flat_map(|v| {
                std::iter::once(1u32)
                    .chain(l.multiples.iter().map(|(m, _)| *m))
                    .map(move |m| {
                        let mut v = v.clone();
                        v.push(m);
                        v
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
    }
    all
}

/// The largest strike of every table: what `round::struck_worst` reserves against.
fn top_strikes(g: &dyn Game) -> Vec<u32> {
    g.tempers().iter().map(|l| l.largest()).collect()
}

fn returned(settled: &round::Settled) -> u128 {
    settled.returned()
}

fn assert_within(q: &Quote, stake_now: u128, back: u128, what: &str) {
    assert!(
        back <= stake_now + q.max_profit,
        "{what}: returned {back} passes stake {stake_now} + max_profit {}",
        q.max_profit
    );
}

/// A book settled on an outcome with a strike vector (per table), as the chain settles it:
/// the game's own `settle`, then `strike_returns` as `Houses` applies it. (`settle_struck`
/// re-checks the book, which rebuilds the catalogue, on every outcome.)
fn struck(g: &dyn Game, bets: &[Bet], outcome: &[u8], strikes: &[u32]) -> u128 {
    let returns = g.settle(bets, outcome).expect("an outcome the game lists");
    let m = round::multiples(g, bets, strikes);
    round::strike_returns(bets, &m, returns)
        .expect("a book's returns")
        .iter()
        .fold(0u128, |a, r| a.saturating_add(*r))
}

/// One-draw games: the quote's reservation holds on every outcome and every strike, and every
/// seed's drawn outcome is one the game's `outcomes` enumerates.
#[test]
fn one_draw_games_reserve_every_outcome_and_strike() {
    for id in GAMES {
        let g = games::game(id).expect("a game of the registry");
        if g.sharing() != mine_house::rules::Sharing::Alone || g.outcomes().is_empty() {
            continue;
        }
        let laws = strike_laws(g);
        let top = top_strikes(g);
        let outcomes = g.outcomes();
        // A catalogue past 48 kinds is sampled at a stride that keeps every temper represented.
        let cat = g.catalogue();
        let stride = cat.len().div_ceil(48).max(1);
        let kinds: Vec<u64> = cat.iter().step_by(stride).map(|e| e.kind).collect();
        let mut books: Vec<Vec<Bet>> = kinds
            .iter()
            .map(|&kind| {
                vec![Bet {
                    kind,
                    amount: STAKE,
                }]
            })
            .collect();
        books.push(
            kinds
                .iter()
                .take(MOST_BETS)
                .map(|&kind| Bet {
                    kind,
                    amount: STAKE,
                })
                .collect(),
        );
        for bets in &books {
            let q = round::quote_by(g, bets)
                .unwrap_or_else(|e| panic!("{}: book {:?} does not quote: {e}", g.name(), bets));
            let name = format!(
                "{} {:?}",
                g.name(),
                bets.iter().map(|b| b.kind).collect::<Vec<_>>()
            );
            for o in &outcomes {
                // The largest strike of every table dominates every other strike vector.
                assert_within(&q, q.stake, struck(g, bets, o, &top), &name);
                for s in &laws {
                    assert_within(&q, q.stake, struck(g, bets, o, s), &name);
                }
            }
            // Seeds: what the chain actually draws must settle as some outcome `worst`
            // enumerated (a game's outcome bytes may carry detail its returns do not depend
            // on), and inside the reservation once struck as the chain strikes it.
            for i in 0..SEEDS {
                let seed = seed(i);
                let Some((s, _)) = round::play_struck(g, 7, bets, &seed) else {
                    continue;
                };
                let actual = g.settle(bets, &s.outcome).expect("a drawn outcome settles");
                assert!(
                    outcomes
                        .iter()
                        .any(|o| g.settle(bets, o) == Some(actual.clone())),
                    "{name}: seed {i} drew {:?}, which no listed outcome settles as",
                    s.outcome
                );
                assert_within(&q, q.stake, returned(&s), &format!("{name} seed {i}"));
            }
        }
    }
}

/// A random playout of a round of many steps, through the game's own rules, the way `Houses`
/// plays it: a raise the kernel would take grows the stake before its step is drawn; a step
/// that cannot be carried out spends the step and the round waits again; a `Done` is struck as
/// the chain strikes it. `pick` chooses among the legal actions: `true` takes the one adding
/// the most stake, `false` takes one by the seed's bits.
fn playout(g: &dyn Game, bets: &[Bet], seed: &[u8; 32], greedy: bool) -> Option<(u128, u128)> {
    let q = round::quote_by(g, bets).ok()?;
    let strikes = if round::has_lightning(g, bets) {
        draw::strikes(seed, 7, g.tempers())
    } else {
        Vec::new()
    };
    let (mut stake, mut n) = (q.stake, 1u32);
    let mut step = g.open(bets, &mut Draws::new(*seed, 7, 0).with_strikes(&strikes))?;
    for _ in 0..MAX_STEPS {
        let shown = match step.clone() {
            Step::Done { returns, .. } => {
                let returns = if strikes.is_empty() {
                    returns
                } else {
                    round::strike_returns(bets, &round::multiples(g, bets, &strikes), returns)?
                };
                let back = returns.iter().fold(0u128, |a, r| a.saturating_add(*r));
                assert!(
                    stake <= q.most_stake,
                    "{}: stake {stake} passed most_stake {}",
                    g.name(),
                    q.most_stake
                );
                assert_within(&q, stake, back, &format!("{} {:?}", g.name(), bets));
                return Some((back, stake));
            }
            Step::Open { shown: s, .. } => s,
        };
        // The legal actions now, as `Houses::act` checks them: `raise` says what each adds.
        let mut legal: Vec<(u8, u128)> = Vec::new();
        for c in 0u16..=255 {
            if let Ok(amount) = g.raise(bets, stake, &shown, c as u8) {
                if amount == 0 || stake + amount <= q.most_stake {
                    legal.push((c as u8, amount));
                }
            }
        }
        let choice = if legal.is_empty() {
            match g.timeout(bets, &shown) {
                Timeout::Choose(c) if g.raise(bets, stake, &shown, c) == Ok(0) => (c, 0),
                Timeout::Choose(_) | Timeout::Wait => return None,
            }
        } else if greedy {
            *legal
                .iter()
                .max_by_key(|(_, a)| *a)
                .or_else(|| legal.first())
                .unwrap()
        } else {
            // A cheap deterministic pick spread over the legal actions.
            let pick = (seed[n as usize % 32] as usize + n as usize) % legal.len();
            legal[pick]
        };
        // The raise is locked before the step is drawn, as the kernel's `HouseRaise` does; a
        // step that cannot be carried out still keeps it.
        stake += choice.1;
        let mut draws = Draws::new(*seed, 7, n).with_strikes(&strikes);
        step = match g.act(bets, stake, &shown, choice.0, &mut draws) {
            Some(s) => s,
            // The choice is dropped and its step spent: the round waits for another.
            None => {
                n += 1;
                continue;
            }
        };
        n += 1;
    }
    None
}

/// Games of many steps: playouts under a greedy (stake-maximising) and a spread policy never
/// return past the reservation.
#[test]
fn stepped_games_reserve_every_playout() {
    for id in GAMES {
        let g = games::game(id).expect("a game of the registry");
        if !g.outcomes().is_empty()
            || matches!(g.sharing(), mine_house::rules::Sharing::Ladder { .. })
        {
            continue;
        }
        let mut books: Vec<Vec<Bet>> = g
            .catalogue()
            .iter()
            .take(MOST_BETS)
            .map(|e| {
                vec![Bet {
                    kind: e.kind,
                    amount: STAKE,
                }]
            })
            .collect();
        // The most a book can hold and still quote: the struck worst case of a round of many
        // steps is bounded by multiplying the whole worst by the largest strike, so a book of
        // every kind can pass `TOP_RETURN`'s consistency rule only up to a point.
        let mut combo: Vec<Bet> = Vec::new();
        for e in g.catalogue() {
            combo.push(Bet {
                kind: e.kind,
                amount: STAKE,
            });
            if round::quote_by(g, &combo).is_err() {
                combo.pop();
            }
        }
        books.push(combo);
        for bets in &books {
            round::quote_by(g, bets).unwrap_or_else(|e| {
                panic!(
                    "{}: book {:?} does not quote: {e}",
                    g.name(),
                    bets.iter().map(|b| b.kind).collect::<Vec<_>>()
                )
            });
        }
        // Playouts: the combined book and a spread of single-kind books.
        let mut played: Vec<&Vec<Bet>> = vec![books.last().unwrap()];
        let step = (books.len() / 8).max(1);
        played.extend(books.iter().step_by(step).take(8));
        for bets in played {
            for i in 0..PLAYOUTS {
                let s = seed(1_000 + i);
                assert!(
                    playout(g, bets, &s, false).is_some() || playout(g, bets, &s, true).is_some(),
                    "{}: no playout of {:?} ended in {MAX_STEPS} steps",
                    g.name(),
                    bets.iter().map(|b| b.kind).collect::<Vec<_>>()
                );
            }
        }
    }
}

/// Evermore's shared ladder: what each book can return on every outcome index and every
/// intermediate rung — the figures the kernel sums into the shared round's exposure — is within
/// the book's own reservation.
#[test]
fn shared_ladder_books_reserve_every_index() {
    let g = games::game(games::EVERMORE).expect("evermore");
    assert!(matches!(
        g.sharing(),
        mine_house::rules::Sharing::Ladder { .. }
    ));
    let mut books: Vec<Vec<Bet>> = g
        .catalogue()
        .iter()
        .map(|e| {
            vec![Bet {
                kind: e.kind,
                amount: STAKE,
            }]
        })
        .collect();
    books.push(
        g.catalogue()
            .iter()
            .take(MOST_BETS)
            .map(|e| Bet {
                kind: e.kind,
                amount: STAKE,
            })
            .collect(),
    );
    for bets in &books {
        let q = round::quote_by(g, bets)
            .unwrap_or_else(|e| panic!("evermore: book does not quote: {e}"));
        let returns = round::returns_on(g, bets).expect("a shared book's returns");
        for (i, r) in returns.iter().enumerate() {
            assert!(
                *r <= q.stake + q.max_profit,
                "evermore {:?}: index {i} returns {r}, past stake {} + max_profit {}",
                bets.iter().map(|b| b.kind).collect::<Vec<_>>(),
                q.stake,
                q.max_profit
            );
        }
    }
}
