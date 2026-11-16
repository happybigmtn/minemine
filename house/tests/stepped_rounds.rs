//! Stepped rounds as a state machine (`HANDOFF.md` section 7, item 24): every legal action
//! sequence of Span, Ridge and Equinox, with timeouts and refusals, proving that every round
//! ends with exactly one settlement inside the reservation the kernel froze at acceptance.
//!
//! The model runs on each game's own replay table — `span::Table`, `craps::Table` and
//! `equinox::Disc` — the same structures `Game::open`, `Game::act`, `Game::raise`,
//! `Game::timeout` and `Game::settle` are built on, so a state the model reaches is a `shown`
//! the chain could show and every transition is an event `apply`/`apply_event` accepts. The
//! draws are the environment: every card position (Span), every dice byte (Ridge) and every
//! flip (Equinox) is enumerated, and every choice a table allows is taken, alone and under the
//! game's timeout rule. What is asserted at every visit:
//!
//! - a round that is not decided always has at least one legal move (no dead state);
//! - a decided round settles exactly once: `Game::settle` on the outcome replays to the
//!   table's returns, the returns fit `stake + max_profit` (what `kernel::house::settle`
//!   checks before it removes the round and releases its exposure), and the stake never passes
//!   the frozen `most_stake`;
//! - the timeout rule's choice is always one the table takes for nothing (`raise == Ok(0)`),
//!   the condition `state.rs` needs to fire it;
//! - choices the table refuses stay refused (`Game::raise` and the table agree).
//!
//! States are quotiented only where the future provably cannot tell the difference: Span by
//! card *values* (a fresh shoe's law and every rule read counts by value, never by position),
//! Ridge by dropping the roll log's length and index (only "worked a roll" and "won on the
//! latest roll" are ever read), Equinox by the lamps alone (the flip log is the outcome's
//! bytes, not its future).

use std::collections::{HashMap, HashSet, VecDeque};

use mine_house::draw::Draws;
use mine_house::games::{self, craps, equinox, span, Bet};
use mine_house::round;
use mine_house::rules::{Game, Step, Timeout};
use mine_kernel::MINE;

/// What the kernel froze for a book: the reservation every settlement must fit.
struct Frozen {
    /// The stake at acceptance.
    stake: u128,
    /// The most the stake may grow to.
    most_stake: u128,
    /// The most profit over every path, struck worst case included.
    max_profit: u128,
}

fn frozen(g: &dyn Game, bets: &[Bet]) -> Frozen {
    let q = round::quote_by(g, bets).unwrap_or_else(|e| {
        panic!(
            "book {:?} does not quote: {e}",
            bets.iter().map(|b| b.kind).collect::<Vec<_>>()
        )
    });
    Frozen {
        stake: q.stake,
        most_stake: q.most_stake,
        max_profit: q.max_profit,
    }
}

/// The settlement a decided round produces, checked the way the kernel checks it
/// (`kernel::house::settle`: `returned <= stake + max_profit`, then the round and its exposure
/// are removed — a second settle finds no round).
fn settled(
    g: &dyn Game,
    bets: &[Bet],
    f: &Frozen,
    stake_now: u128,
    outcome: &[u8],
    returns: &[u128],
) {
    assert!(
        stake_now <= f.most_stake,
        "the stake grew past the frozen most: {stake_now} > {}",
        f.most_stake
    );
    let total = returns.iter().fold(0u128, |a, r| a.saturating_add(*r));
    assert!(
        total <= stake_now + f.max_profit,
        "a settlement of {total} passed stake {stake_now} + max_profit {}",
        f.max_profit
    );
    assert_eq!(
        g.settle(bets, outcome),
        Some(returns.to_vec()),
        "the settled outcome does not replay to its returns"
    );
}

/// The timeout rule as `state.rs` fires it: a `Choose` whose raise is nothing. A `Choose` that
/// would add to the stake parks the round instead — none of the three games' rules do that,
/// and if one did the round would wait for the player with no deadline.
fn timeout_choice(g: &dyn Game, bets: &[Bet], stake: u128, shown: &[u8]) -> Option<u8> {
    match g.timeout(bets, shown) {
        Timeout::Choose(c) if g.raise(bets, stake, shown, c) == Ok(0) => Some(c),
        Timeout::Choose(c) => panic!("timeout choice {c} is not free: {:?}", g.raise(bets, stake, shown, c)),
        Timeout::Wait => None,
    }
}

#[derive(Default)]
struct Tally {
    states: usize,
    moves: usize,
    settled: usize,
}

impl Tally {
    fn report(&self, name: &str) {
        eprintln!(
            "{name}: {} states, {} moves, {} settlements",
            self.states, self.moves, self.settled
        );
    }
}

// ---------------------------------------------------------------------------
// Equinox: flips and rides, enumerable exactly.
// ---------------------------------------------------------------------------

struct EqNode {
    d: equinox::Disc,
    shown: Vec<u8>,
}

/// Every terminal of a run of flips: `run` flips while the disc is live and not waiting, so a
/// run's outcomes are the flip sequences up to the first stop.
fn eq_runs(d: &equinox::Disc) -> Vec<(equinox::Disc, Vec<u8>)> {
    if !(d.live() && !d.waiting()) {
        return vec![(d.clone(), Vec::new())];
    }
    let mut out = Vec::new();
    for f in [equinox::DAY, equinox::NIGHT] {
        let mut d2 = d.clone();
        if d2.flip(f).is_some() {
            for (d3, mut suf) in eq_runs(&d2) {
                let mut s = vec![f];
                s.append(&mut suf);
                out.push((d3, s));
            }
        }
    }
    out
}

fn eq_key(d: &equinox::Disc) -> Vec<u8> {
    let mut k = Vec::new();
    k.push(d.ride_due as u8);
    k.extend_from_slice(&d.multiple.to_be_bytes());
    k.push(d.lamps.len() as u8);
    for l in &d.lamps {
        k.extend_from_slice(&l.stake.to_be_bytes());
        k.push(l.face);
        k.push(l.target);
        k.push(l.wins);
        k.push(match l.fate {
            equinox::Fate::Live => 0,
            equinox::Fate::Lost => 1,
            equinox::Fate::Reached => 2,
            equinox::Fate::Taken => 3,
        });
        k.push(l.struck as u8);
    }
    k
}

fn explore_equinox_book(g: &dyn Game, bets: &[Bet], f: &Frozen) -> Tally {
    let mut tally = Tally::default();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut queue: VecDeque<EqNode> = VecDeque::new();
    let start = equinox::Disc::new(bets).expect("the book is on the disc");
    seen.insert(eq_key(&start));
    queue.push_back(EqNode {
        d: start,
        shown: Vec::new(),
    });
    while let Some(node) = queue.pop_front() {
        tally.states += 1;
        let d = &node.d;
        // The shown always replays to this disc.
        assert_eq!(
            equinox::replay(bets, &node.shown).as_ref(),
            Some(d),
            "shown does not replay to its disc"
        );
        // The timeout rule can always fire where the rules wait, and only takes free choices.
        if let Some(c) = timeout_choice(g, bets, f.stake, &node.shown) {
            assert!(
                d.choices().contains(&c),
                "the timeout's choice {c} is not one the disc takes"
            );
        }
        // The choices the interface admits are exactly the disc's.
        for c in 0u8..=5 {
            let ok = g.raise(bets, f.stake, &node.shown, c).is_ok();
            assert_eq!(
                ok,
                d.choices().contains(&c),
                "raise and the disc disagree on choice {c}"
            );
        }
        if d.done() {
            tally.settled += 1;
            let mut outcome = node.shown.clone();
            outcome.push(equinox::END);
            let returns = d.returns().expect("a decided disc returns");
            settled(g, bets, f, f.stake, &outcome, &returns);
            // The same settlement under every strike the table can carry.
            for m in 1..=5u32 {
                let struck =
                    round::strike_returns(bets, &round::multiples(g, bets, &[m]), returns.clone())
                        .expect("strikes per bet");
                let total = struck.iter().fold(0u128, |a, r| a.saturating_add(*r));
                assert!(
                    total <= f.stake + f.max_profit,
                    "struck x{m}: {total} passed the reservation {}",
                    f.stake + f.max_profit
                );
            }
            continue;
        }
        let m0 = tally.moves;
        let mut push = |d2: equinox::Disc, shown: Vec<u8>| {
            tally.moves += 1;
            let k = eq_key(&d2);
            if seen.insert(k) {
                queue.push_back(EqNode { d: d2, shown });
            }
        };
        if d.ride_due {
            for (d2, suffix) in eq_runs(d) {
                let mut shown = node.shown.clone();
                shown.extend_from_slice(&suffix);
                push(d2, shown);
            }
        } else if d.waiting() {
            // TAKE, then the run its choice leaves.
            let mut d2 = d.clone();
            d2.take().expect("waiting takes");
            let mut shown = node.shown.clone();
            shown.push(equinox::TAKE_MARK + equinox::TAKE);
            for (d3, suffix) in eq_runs(&d2) {
                let mut s = shown.clone();
                s.extend_from_slice(&suffix);
                push(d3, s);
            }
            // RIDE DAY / RIDE NIGHT: the flip is the next step's.
            for (c, face) in [
                (equinox::RIDE_DAY, equinox::DAY),
                (equinox::RIDE_NIGHT, equinox::NIGHT),
            ] {
                let mut d2 = d.clone();
                d2.multiple = 1;
                d2.ride(face).expect("waiting rides");
                let mut shown = node.shown.clone();
                shown.push(equinox::TAKE_MARK + c);
                push(d2, shown);
            }
        } else {
            // A boundary state that is live, undecided and not waiting: only a run can follow.
            for (d2, suffix) in eq_runs(d) {
                let mut shown = node.shown.clone();
                shown.extend_from_slice(&suffix);
                push(d2, shown);
            }
        }
        assert!(tally.moves > m0, "a live Equinox state offered no move");
    }
    tally
}

#[test]
fn equinox_calm_beside_struck_is_refused() {
    // The struck worst case multiplies the whole book's profit bound; a calm bet beside a
    // struck one passes `TOP_RETURN`, so the house refuses the book before it is placed.
    let g = &equinox::Equinox;
    let bets = [
        Bet {
            kind: 3,
            amount: MINE,
        },
        Bet {
            kind: 101,
            amount: MINE / 5,
        },
    ];
    assert_eq!(round::quote_by(g, &bets), Err("house/stake"));
}

#[test]
fn equinox_every_book_settles_once_inside_its_reservation() {
    let g = &equinox::Equinox;
    let u = MINE;
    let mut books: Vec<Vec<Bet>> = (1..=10u64)
        .map(|k| Bet {
            kind: k,
            amount: u,
        })
        .chain((11..=20u64).map(|k| Bet {
            kind: k,
            amount: u,
        }))
        .chain([101u64, 111].map(|k| Bet {
            kind: k,
            amount: u,
        }))
        .map(|b| vec![b])
        .collect();
    books.push(vec![
        Bet { kind: 1, amount: u },
        Bet {
            kind: 11,
            amount: u / 10,
        },
    ]);
    // A calm bet beside a struck one is refused at quote: the struck worst case multiplies the
    // whole book, past `TOP_RETURN` (round.rs `struck_worst`), so no such book can be placed.
    books.push(vec![
        Bet { kind: 3, amount: u },
        Bet {
            kind: 12,
            amount: 7 * u / 10,
        },
    ]);
    books.push(vec![
        Bet {
            kind: 101,
            amount: u / 5,
        },
        Bet {
            kind: 111,
            amount: u / 2,
        },
    ]);
    books.push(vec![
        Bet { kind: 10, amount: u },
        Bet {
            kind: 20,
            amount: u,
        },
    ]);
    let mut total = Tally::default();
    for bets in &books {
        let f = frozen(g, bets);
        let t = explore_equinox_book(g, bets, &f);
        eprintln!(
            "equinox {:?}: {} states",
            bets.iter().map(|b| b.kind).collect::<Vec<_>>(),
            t.states
        );
        total.states += t.states;
        total.moves += t.moves;
        total.settled += t.settled;
    }
    total.report("equinox");
    assert!(total.settled > 0);
}

// ---------------------------------------------------------------------------
// Ridge (craps): rolls, take-downs, odds, presses, the idle timeout and settle.
// ---------------------------------------------------------------------------

/// The choice bytes a Ridge table can take besides a roll: take-downs, odds, presses, the idle
/// take-down and settle. `ROLL` is 0 and aliases a dice byte, so rolls are enumerated as dice.
/// `JOIN` (0xFD) is how a book's shown begins, never a choice at a stage.
const CRAPS_CHOICES: std::ops::RangeInclusive<u16> = 0x40..=0xFF;

fn craps_key(t: &craps::Table) -> Vec<u8> {
    let mut k = Vec::new();
    k.push(t.before as u8);
    k.push(t.puck.unwrap_or(0));
    k.push(t.lamps.len() as u8);
    let latest = t.rolls.len().checked_sub(1);
    for l in &t.lamps {
        k.extend_from_slice(&l.stake.to_be_bytes());
        k.extend_from_slice(&l.odds.to_be_bytes());
        k.push(l.point.unwrap_or(0));
        k.push(match l.fate {
            craps::Fate::Waiting => 0,
            craps::Fate::Up => 1,
            craps::Fate::Won => 2,
            craps::Fate::Lost => 3,
            craps::Fate::Push => 4,
            craps::Fate::Down => 5,
        });
        k.extend_from_slice(&l.back.to_be_bytes());
        // `l.rolls` is read only as `== 0` (a bet's first working roll is charged its life's
        // C); `won_at` only against the latest roll (a press window). The absolute counts are
        // the roll log's, which the round's future never reads.
        k.push((l.rolls > 0) as u8);
        k.extend_from_slice(&l.marks.to_be_bytes());
        k.push(l.stones);
        k.extend_from_slice(&l.first.to_be_bytes());
        k.extend_from_slice(&l.banked.to_be_bytes());
        k.push(l.presses);
        k.push((l.won_at.is_some() && l.won_at == latest) as u8);
    }
    k
}

/// The stake the kernel holds for this table: the book's plus every odds raise taken.
fn craps_stake(f: &Frozen, t: &craps::Table) -> u128 {
    f.stake + t.lamps.iter().fold(0u128, |a, l| a.saturating_add(l.odds))
}

fn explore_craps_book(g: &dyn Game, bets: &[Bet], f: &Frozen, starts: &[craps::Table]) -> Tally {
    let mut tally = Tally::default();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut queue: VecDeque<craps::Table> = VecDeque::new();
    for t in starts {
        let k = craps_key(t);
        if seen.insert(k) {
            queue.push_back(t.clone());
        }
    }
    while let Some(t) = queue.pop_front() {
        tally.states += 1;
        let shown = &t.events;
        // The timeout rule can always fire where the rules wait, and only takes free choices.
        let stake = craps_stake(f, &t);
        if let Some(c) = timeout_choice(g, bets, stake, shown) {
            assert!(
                t.allows(c).is_ok(),
                "the timeout's choice {c:#x} is not one the table takes"
            );
        }
        let m0 = tally.moves;
        let mut push = |t2: craps::Table| {
            tally.moves += 1;
            let k = craps_key(&t2);
            if seen.insert(k) {
                queue.push_back(t2);
            }
        };
        if t.done() {
            tally.settled += 1;
            // Exactly one settlement: the decided round's way out is SETTLE (or a press that
            // reopens it). The outcome is the events then SETTLE.
            let mut outcome = t.events.clone();
            outcome.push(craps::SETTLE);
            let returns = t.returns().expect("a decided table returns");
            settled(g, bets, f, stake, &outcome, &returns);
            // Through the interface, the same step is a Done.
            let mut draws = Draws::new(mine_core::keccak256(b"stepped-rounds"), 1, 0);
            match g.act(bets, stake, shown, craps::SETTLE, &mut draws) {
                Some(Step::Done {
                    outcome: o,
                    returns: r,
                }) => {
                    assert_eq!(o, outcome);
                    assert_eq!(r, returns);
                }
                other => panic!("SETTLE on a decided round gave {other:?}"),
            }
            // What the table still takes besides SETTLE is a press or nothing: no second
            // settle, and a refused choice stays refused through `apply`.
            for c in CRAPS_CHOICES {
                let c = c as u8;
                if c == craps::SETTLE || c == craps::JOIN {
                    continue;
                }
                let mut t2 = t.clone();
                if t.allows(c).is_ok() {
                    assert!(t2.apply(c).is_some(), "an allowed choice {c:#x} did not apply");
                    push(t2);
                } else {
                    assert!(t2.apply(c).is_none(), "a refused choice {c:#x} applied");
                }
            }
            continue;
        }
        // Every roll the dice can show.
        for d in 0..36u8 {
            let mut t2 = t.clone();
            if t2.apply(d).is_some() {
                push(t2);
            }
        }
        // Every choice the table allows, and the refusals the interface agrees on.
        for c in CRAPS_CHOICES {
            let c = c as u8;
            if c == craps::SETTLE || c == craps::JOIN {
                continue;
            }
            if t.allows(c).is_ok() {
                let mut t2 = t.clone();
                if t2.apply(c).is_some() {
                    push(t2);
                }
            }
        }
        for c in [0xFBu8, 0xFC, 0xF0, 0x77, 0xEE] {
            assert!(
                g.raise(bets, stake, shown, c).is_err(),
                "the interface took a refused choice {c:#x}"
            );
        }
        assert!(tally.moves > m0, "an undecided Ridge state offered no move");
    }
    tally
}

/// Every distinct table a book of `bets` can join a hand as: the hand's rolls before the join
/// (every sequence of one to three rolls) move only the puck.
fn joined_tables(bets: &[Bet]) -> Vec<craps::Table> {
    let g = &craps::Craps;
    let mut tables: HashMap<Vec<u8>, craps::Table> = HashMap::new();
    let mut prefixes: Vec<Vec<u8>> = vec![Vec::new()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for p in &prefixes {
            for d in 0..36u8 {
                let mut q = p.clone();
                q.push(d);
                next.push(q);
            }
        }
        for p in &next {
            if let Ok(shown) = g.join(bets, p) {
                if let Some(t) = craps::replay(bets, &shown) {
                    tables.entry(craps_key(&t)).or_insert(t);
                }
            }
        }
        prefixes = next;
    }
    tables.into_values().collect()
}

fn craps_books() -> Vec<(Vec<Bet>, Vec<craps::Table>)> {
    use craps::k;
    let u = MINE;
    let one = |kind: u64| Bet { kind, amount: u };
    let mut out: Vec<(Vec<Bet>, Vec<craps::Table>)> = Vec::new();
    let mut add = |bets: Vec<Bet>| {
        let t = craps::Table::new(&bets).expect("the book is on the table");
        out.push((bets, vec![t]));
    };
    // Every bet kind alone: every class of the catalogue.
    for kind in [
        k::PASS,
        k::DONT_PASS,
        k::COME,
        k::DONT_COME,
        k::FIELD,
        5,
        8,
        11,
        14,
        17,
        20,
        k::TWO,
        k::THREE,
        k::SEVEN,
        k::ELEVEN,
        k::TWELVE,
        26,
        29,
        31,
        k::LOW,
        k::HIGH,
        k::WHOLE,
        k::BEACONS,
        k::CAIRN,
        38,
        41,
        42,
        45,
        k::PRESSING,
        49,
        k::PRESSING_OUTER,
        55,
    ] {
        add(vec![one(kind)]);
    }
    // Books that mix the mechanics: hedges, odds behind lines, presses beside lines, the
    // waiting bets the idle timeout takes down, and every bonus bet at once.
    add(vec![one(k::PASS), one(k::COME), one(k::FIELD)]);
    add(vec![one(k::PASS), one(k::DONT_PASS)]);
    add(vec![one(5), one(11), one(17)]);
    add(vec![
        one(k::LOW),
        one(k::HIGH),
        one(k::WHOLE),
        one(k::BEACONS),
        one(k::CAIRN),
    ]);
    add(vec![one(k::PRESSING), one(k::PASS), one(k::COME)]);
    add(vec![one(k::COME), one(k::DONT_COME)]);
    add(vec![
        one(k::TWO),
        one(k::THREE),
        one(k::SEVEN),
        one(k::ELEVEN),
        one(k::TWELVE),
        one(26),
        one(28),
        one(30),
        one(31),
    ]);
    add(vec![one(38), one(40), one(42), one(44)]);
    // Books that join a hand in progress.
    for kind in [k::COME, k::FIELD, 5, 11, k::PRESSING, 26] {
        let bets = vec![one(kind)];
        let mut starts = vec![craps::Table::new(&bets).expect("on the table")];
        starts.extend(joined_tables(&bets));
        out.push((bets, starts));
    }
    out
}

#[test]
fn craps_retired_any_craps_is_refused() {
    let g = &craps::Craps;
    let bets = [Bet {
        kind: craps::k::ANY_CRAPS,
        amount: MINE,
    }];
    assert!(round::quote_by(g, &bets).is_err());
    assert!(craps::Table::new(&bets).is_some(), "the table still replays it");
}

#[test]
fn ridge_every_book_settles_once_inside_its_reservation() {
    let g = games::game(games::CRAPS).unwrap();
    let mut total = Tally::default();
    for (bets, starts) in craps_books() {
        let f = frozen(g, &bets);
        let t = explore_craps_book(g, &bets, &f, &starts);
        eprintln!(
            "craps {:?}: {} states",
            bets.iter().map(|b| b.kind).collect::<Vec<_>>(),
            t.states
        );
        total.states += t.states;
        total.moves += t.moves;
        total.settled += t.settled;
    }
    total.report("craps");
    assert!(total.settled > 0);
}

// ---------------------------------------------------------------------------
// Span (blackjack): every card, every choice, the peek, insurance and timeouts.
// ---------------------------------------------------------------------------

fn span_key(t: &span::Table) -> Vec<u8> {
    let mut k = Vec::new();
    k.push(match t.phase {
        span::Phase::Deal => 0,
        span::Phase::Insurance => 1,
        span::Phase::Peek => 2,
        span::Phase::Player => 3,
        span::Phase::DealerNext => 4,
        span::Phase::Dealer => 5,
        span::Phase::Over => 6,
    });
    k.extend_from_slice(&(t.turn as u32).to_be_bytes());
    // The pending choice is private; it is exactly (last choice event, cards drawn since it),
    // which the event tail gives.
    let (mut last, mut cards) = (0u8, 0u8);
    if let Some(events) = span::events(&t.events) {
        for e in events {
            if e.len() == 2 {
                cards = cards.saturating_add(1);
            } else if e[0] != span::CLEAR {
                last = e[0];
                cards = 0;
            }
        }
    }
    k.push(last);
    k.push(cards.min(3));
    // A pending draw (a hit, double or split awaiting its card) names hands by position:
    // `turn` and `turn + 1`. Those states keep the hands in order.
    let ordered = t.phase == span::Phase::Player && matches!(t.wants(), span::Want::Card(_));
    let sig = |h: &span::Hand| -> Vec<u8> {
        let mut v = h.values();
        v.sort_unstable();
        let mut s = v;
        s.push(0xFF); // separator: values are <= 10
        s.push(h.doubled as u8);
        s.push(h.from_split as u8);
        s.push(h.stood as u8);
        s
    };
    if ordered {
        k.push(t.turn as u8);
        for h in &t.hands {
            k.extend_from_slice(&sig(h));
            k.push(0xFE);
        }
    } else {
        // Otherwise only the sequence of hands still to play matters, in play order; stood
        // hands are read only by `returns`, a sum, so their order is free.
        let mut live: Vec<Vec<u8>> = Vec::new();
        let mut done: Vec<Vec<u8>> = Vec::new();
        for h in &t.hands {
            if h.stood {
                done.push(sig(h));
            } else {
                live.push(sig(h));
            }
        }
        done.sort();
        for s in live.iter().chain(done.iter()) {
            k.extend_from_slice(s);
            k.push(0xFE);
        }
        // Which hand of the live sequence the turn names (0xFF when it names none, as in the
        // dealer phases, where `turn` is never read again).
        let acting = t
            .hands
            .get(t.turn)
            .filter(|h| !h.stood)
            .and_then(|h| {
                let s = sig(h);
                live.iter().position(|x| *x == s)
            })
            .map(|i| i as u16 + 1)
            .unwrap_or(0);
        k.extend_from_slice(&acting.to_be_bytes());
    }
    let dv = t.dealer_values();
    if let Some((&first, rest)) = dv.split_first() {
        k.push(first);
        let mut rest = rest.to_vec();
        rest.sort_unstable();
        for x in rest {
            k.push(x);
        }
    }
    k.push(t.insured as u8);
    k.push(t.clear as u8);
    k.push(t.raised as u8);
    match t.offer {
        Some((n, tens)) => {
            k.push(1);
            k.extend_from_slice(&n.to_be_bytes());
            k.extend_from_slice(&tens.to_be_bytes());
        }
        None => k.push(0),
    }
    k
}

/// The shoe's unseen positions by card value (1 to 10), and the positions themselves.
fn span_left(t: &span::Table) -> ([u32; 11], Vec<u16>) {
    let mut seen = [false; span::SHOE as usize];
    for p in t
        .hands
        .iter()
        .flat_map(|h| h.cards.iter())
        .chain(t.dealer.iter())
    {
        seen[*p as usize] = true;
    }
    let mut counts = [0u32; 11];
    let mut pos = Vec::new();
    for p in 0..span::SHOE {
        if !seen[p as usize] {
            pos.push(p);
            counts[span::value_at(p) as usize] += 1;
        }
    }
    (counts, pos)
}

fn span_card_event(pos: u16) -> [u8; 2] {
    [span::CARD | (pos >> 8) as u8, (pos & 0xFF) as u8]
}

/// The first unseen position of a value, for a value-level move's concrete card.
fn span_pos_of(pos: &[u16], value: u8) -> Option<u16> {
    pos.iter()
        .copied()
        .find(|p| span::value_at(*p) == value)
}

/// A state key as 64 bits of its hash: Span's space is ~10^8 states deep-first, where full
/// keys would not fit memory. A collision could only hide a state, never reach a false one;
/// at ~10^9 visited the odds any two share a hash are ~3 in 100.
fn hashed(key: &[u8]) -> u64 {
    let h = mine_core::keccak256(key);
    u64::from_be_bytes(h[..8].try_into().unwrap())
}

fn explore_span_book(g: &dyn Game, bets: &[Bet], f: &Frozen) -> Tally {
    let mut tally = Tally::default();
    // The space is partitioned by the dealer's up card: it is dealt once at the third event
    // and never changes, so the ten subspaces are disjoint and `seen` stays a tenth of the
    // size the whole-space run needs — which passed this host's memory. The eleven states
    // before the up card exists (the empty table and one first card of each value) belong
    // to no partition; they are `Want::Card` states whose only assertion is that a card
    // applies, checked directly below.
    let pre = span::Table::new(bets).expect("the book is on the table");
    assert!(matches!(pre.wants(), span::Want::Card(span::Kind::Open)));
    tally.states += 1;
    for v in 1..=10u8 {
        let mut t = pre.clone();
        let (counts, pos) = span_left(&t);
        assert!(counts[v as usize] > 0);
        let p = span_pos_of(&pos, v).expect("a counted value has a card");
        assert!(t.apply_event(&span_card_event(p)).is_some());
        tally.states += 1;
        tally.moves += 1;
        assert!(matches!(t.wants(), span::Want::Card(span::Kind::Open)));
    }
    // `SPAN_UPS` selects the partitions this run explores (`"1-4"` or `"1,3,7"`): the ten
    // subspaces are disjoint, so parallel runs over disjoint lists cover the whole space
    // and their tallies sum.
    let ups: Vec<u8> = match std::env::var("SPAN_UPS") {
        Ok(s) => s
            .split(',')
            .flat_map(|part| {
                let mut ends = part.split('-').map(|e| e.parse::<u8>().expect("SPAN_UPS"));
                let (a, b) = (ends.next().expect("SPAN_UPS"), ends.next().unwrap_or(0));
                if b == 0 { a..=a } else { a..=b }
            })
            .collect(),
        Err(_) => (1..=10).collect(),
    };
    for up in ups {
        let before = tally.states;
        explore_span_up(g, bets, f, up, &mut tally);
        eprintln!("span up={up}: {} states", tally.states - before);
    }
    tally
}

/// How many hands a split may make (span's [`bj::MOST_HANDS`]).
const SPAN_PARTS: usize = 4;

/// A boundary record between parts of a partition: the state's own `events` (which replays
/// to it exactly) prefixed by the first card's value of the deal lineage it came from.
fn span_frontier_write<W: std::io::Write>(w: &mut W, lineage: u8, events: &[u8]) {
    w.write_all(&[lineage]).unwrap();
    w.write_all(&(events.len() as u16).to_le_bytes()).unwrap();
    w.write_all(events).unwrap();
}

fn span_frontier_path(up: u8, hands: usize) -> std::path::PathBuf {
    // The first-card selector names the file too, so runs over disjoint `SPAN_C1` sets for
    // one up card never share a frontier.
    let c = match std::env::var("SPAN_C1") {
        Ok(s) => s.replace(',', "-").replace('-', "_"),
        Err(_) => "all".to_string(),
    };
    std::env::temp_dir().join(format!("draupnir-span-frontier-u{up}-h{hands}-c{c}.bin"))
}

/// Replays a seed record into its table and pushes it when its key is new to `seen`.
fn span_seed(
    seen: &mut HashSet<u64>,
    stack: &mut Vec<(span::Table, u8)>,
    bets: &[Bet],
    lineage: u8,
    events: &[u8],
) {
    let t = span::replay(bets, events).expect("a seed replays");
    let k = span_key(&t);
    if seen.insert(hashed(&k)) {
        stack.push((t, lineage));
    }
}

/// The states whose dealer's up card has value `up`, explored part by part over the number
/// of hands. Hands only grow (a split inserts one and none is ever removed), so the spaces
/// of one, two, three and four hands are disjoint and a state descends to a deeper part
/// only across a split. While part `k` runs, every `k + 1`-hand successor it finds is
/// appended to a frontier file instead of being explored; when the part drains, the
/// file's states are replayed in bounded chunks as the next part's seeds and deduplicated
/// on the next part's fresh `seen`. A whole-`up` `seen` passed this host's memory; a
/// part's does not.
fn explore_span_up(g: &dyn Game, bets: &[Bet], f: &Frozen, up: u8, tally: &mut Tally) {
    use std::io::{BufReader, BufWriter, Read};
    // `SPAN_C1` selects the first-card values this run starts from (`"1-4"` or `"1,3,7"`):
    // a finer split for a partition too big for one run's `seen`. The frontier records
    // carry the lineage so a deep part can be re-run for a subset of first cards. Every
    // state's first hand keeps its deal's first card, so each state belongs to exactly
    // one lineage and disjoint `SPAN_C1` lists give disjoint subspaces.
    let c1s: Vec<u8> = match std::env::var("SPAN_C1") {
        Ok(s) => s
            .split(',')
            .flat_map(|part| {
                let mut ends = part.split('-').map(|e| e.parse::<u8>().expect("SPAN_C1"));
                let (a, b) = (ends.next().expect("SPAN_C1"), ends.next().unwrap_or(0));
                if b == 0 { a..=a } else { a..=b }
            })
            .collect(),
        Err(_) => (1..=10).collect(),
    };
    // The first part's seeds: the two-card deals with this up card, one per first card.
    let mut seeds: Vec<(u8, Vec<u8>)> = Vec::new();
    for c1 in &c1s {
        let mut t = span::Table::new(bets).expect("the book is on the table");
        for v in [*c1, up] {
            let (counts, pos) = span_left(&t);
            assert!(counts[v as usize] > 0, "the shoe has no card of value {v}");
            let p = span_pos_of(&pos, v).expect("a counted value has a card");
            assert!(t.apply_event(&span_card_event(p)).is_some());
        }
        seeds.push((*c1, t.events));
    }
    for hands in 1..=SPAN_PARTS {
        // Depth-first: the breadth-first queue of tables ran to tens of gigabytes on this
        // space; the stack holds one table per event deep, the frontier nothing.
        let mut stack: Vec<(span::Table, u8)> = Vec::new();
        let mut seen: HashSet<u64> = HashSet::new();
        // Seeds for hands == 1 are the deals; for deeper parts they are the previous
        // part's frontier file, read in bounded chunks as the stack drains so the seed
        // set never sits in memory as tables. A `SPAN_C1` run keeps only its own
        // first-card lineages.
        let mut fr = if hands == 1 {
            for (lineage, events) in &seeds {
                span_seed(&mut seen, &mut stack, bets, *lineage, events);
            }
            None
        } else {
            Some(BufReader::new(
                std::fs::File::open(span_frontier_path(up, hands - 1)).expect("frontier"),
            ))
        };
        let mut fr_done = false;
        let file = std::fs::File::create(span_frontier_path(up, hands)).expect("frontier");
        let mut fw = BufWriter::new(file);
        loop {
            while stack.is_empty() && !fr_done {
                match fr.as_mut() {
                    None => fr_done = true,
                    Some(r) => {
                        for _ in 0..(1 << 16) {
                            let mut head = [0u8; 3];
                            if r.read_exact(&mut head).is_err() {
                                fr_done = true;
                                break;
                            }
                            let (lineage, len) = (head[0], u16::from_le_bytes([head[1], head[2]]));
                            let mut events = vec![0u8; len as usize];
                            r.read_exact(&mut events).expect("a frontier record");
                            if c1s.contains(&lineage) {
                                span_seed(&mut seen, &mut stack, bets, lineage, &events);
                            }
                        }
                    }
                }
            }
            let Some((t, lineage)) = stack.pop() else {
                break;
            };
            tally.states += 1;
            if tally.states % 1_000_000 == 0 {
                eprintln!("  span up={up} hands={hands}: {} states", tally.states);
            }
            // The timeout rule is consulted only where a step ends waiting for a choice;
            // mid-draw states (`Want::Card`, `Want::Peek`) are inside a step and have no
            // deadline.
            if matches!(t.wants(), span::Want::Choice) {
                if let Some(c) = timeout_choice(g, bets, t.staked(), &t.events) {
                    assert!(
                        t.allows(c).is_ok(),
                        "the timeout's choice {c} is not one the table takes"
                    );
                }
            }
            let m0 = tally.moves;
            // A successor stays in this part or crosses the split boundary into the next:
            // hands only ever grow, one at a time.
            let mut push = |t2: span::Table| {
                tally.moves += 1;
                let h = t2.hands.len();
                let k = span_key(&t2);
                if h == hands {
                    if seen.insert(hashed(&k)) {
                        stack.push((t2, lineage));
                    }
                } else if h == hands + 1 {
                    // A boundary state goes to the next part's file undeduplicated —
                    // the file would outgrow a second in-memory set — and the seed
                    // load drops repeats on `seen` instead.
                    span_frontier_write(&mut fw, lineage, &t2.events);
                } else {
                    unreachable!("a move gave {h} hands in part {hands}");
                }
            };
            match t.wants() {
                span::Want::End => {
                    tally.settled += 1;
                    let mut outcome = t.events.clone();
                    outcome.push(span::END);
                    let returns = vec![t.returns().expect("a decided table returns")];
                    settled(g, bets, f, t.staked(), &outcome, &returns);
                }
                span::Want::Choice => {
                    for c in t.choices() {
                        // The interface agrees the choice is taken.
                        assert!(
                            g.raise(bets, t.staked(), &t.events, c).is_ok(),
                            "the interface refused an allowed choice {c}"
                        );
                        let mut t2 = t.clone();
                        assert!(
                            t2.apply_event(&[c]).is_some(),
                            "an allowed choice {c} did not apply"
                        );
                        push(t2);
                    }
                    // Refusals the interface and the table agree on.
                    for c in [0u8, 9, 10, 100, 255] {
                        assert_eq!(
                            g.raise(bets, t.staked(), &t.events, c).is_ok(),
                            t.allows(c).is_ok(),
                            "raise and the table disagree on {c}"
                        );
                        if !t.allows(c).is_ok() {
                            let mut t2 = t.clone();
                            assert!(t2.apply_event(&[c]).is_none());
                        }
                    }
                }
                span::Want::Peek => {
                    let (counts, pos) = span_left(&t);
                    let up = t.up().expect("the peek has an up card");
                    let hole = mine_edge_rules::blackjack::natural_hole(up)
                        .expect("the peek is under an ace or a ten");
                    let unseen_total: u32 = counts.iter().sum();
                    assert!(unseen_total > 0, "the shoe ran out mid-round");
                    // A drawn card that is not the natural is not kept: CLEAR. Possible
                    // while an unseen value other than the hole's remains.
                    if (1..=10).any(|v| v != hole && counts[v as usize] > 0) {
                        let mut t2 = t.clone();
                        assert!(t2.apply_event(&[span::CLEAR]).is_some());
                        push(t2);
                    }
                    // The natural's card.
                    if let Some(p) = span_pos_of(&pos, hole) {
                        let mut t2 = t.clone();
                        assert!(t2.apply_event(&span_card_event(p)).is_some());
                        push(t2);
                    }
                }
                span::Want::Card(kind) => {
                    let (counts, pos) = span_left(&t);
                    let n: u32 = counts.iter().sum();
                    assert!(n > 0, "the shoe ran out mid-round");
                    let mut values: Vec<u8> = Vec::new();
                    match (kind, t.barred()) {
                        (span::Kind::Open, _) | (_, None) => {
                            values.extend((1..=10).filter(|v| counts[*v as usize] > 0));
                        }
                        (span::Kind::Hole, Some(b)) => {
                            values
                                .extend((1..=10).filter(|v| *v != b && counts[*v as usize] > 0));
                        }
                        (span::Kind::Barred, Some(b)) => {
                            let tb = counts[b as usize];
                            assert!(n > tb, "the barred shoe emptied");
                            for v in 1..=10u8 {
                                let w = if v == b { n - tb } else { n - tb - 1 };
                                if counts[v as usize] > 0 && w > 0 {
                                    values.push(v);
                                }
                            }
                        }
                    }
                    for v in values {
                        let p = span_pos_of(&pos, v).expect("a counted value has a card");
                        let mut t2 = t.clone();
                        assert!(
                            t2.apply_event(&span_card_event(p)).is_some(),
                            "a drawn card did not apply"
                        );
                        push(t2);
                    }
                }
            }
            assert!(
                tally.moves > m0 || matches!(t.wants(), span::Want::End),
                "a live Span state offered no move"
            );
        }
        drop(fw);
        eprintln!(
            "  span up={up} hands={hands}: part done at {} states",
            tally.states
        );
    }
}

#[test]
fn span_every_action_settles_once_inside_its_reservation() {
    let g = games::game(games::SPAN).unwrap();
    let bets = [Bet {
        kind: span::MAIN,
        amount: 2 * MINE,
    }];
    let f = frozen(g, &bets);
    let t = explore_span_book(g, &bets, &f);
    t.report("span");
    assert!(t.settled > 0);
}
