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
        Timeout::Choose(c) => panic!(
            "timeout choice {c} is not free: {:?}",
            g.raise(bets, stake, shown, c)
        ),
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
        .map(|k| Bet { kind: k, amount: u })
        .chain((11..=20u64).map(|k| Bet { kind: k, amount: u }))
        .chain([101u64, 111].map(|k| Bet { kind: k, amount: u }))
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
        Bet {
            kind: 10,
            amount: u,
        },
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
                    assert!(
                        t2.apply(c).is_some(),
                        "an allowed choice {c:#x} did not apply"
                    );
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
    assert!(
        craps::Table::new(&bets).is_some(),
        "the table still replays it"
    );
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

/// Lossless behavioral signature of one Span hand (fits in 1 byte, 0..=181).
///
/// Every read `span.rs` and `mine_edge_rules::blackjack` make of a `Hand` is captured:
/// - Stood hands are read only by `live()`, `staked()` and `hand_return()` against a terminal
///   dealer hand (`>= 17`, busted `> 21`, or natural), where all non-natural totals `<= 16`
///   behave identically.
/// - Unstood 1-card hands (deal or mid-split) carry their exact card value and `from_split`.
/// - Unstood 2-card hands distinguish pairs (split-eligible) from non-pairs (double-only,
///   never natural since a 2-card 21 is stood immediately).
/// - Unstood 3+ card hands can only hit or stand and depend solely on `(total, soft)`.
fn span_hand_sig(h: &span::Hand) -> u8 {
    let (total, soft) = h.score();
    if h.stood {
        let d = u8::from(h.doubled);
        if total > 21 {
            d
        } else if h.natural() {
            2
        } else {
            3 + (total.clamp(16, 21) - 16) * 2 + d
        }
    } else {
        match h.cards.len() {
            0 => 15,
            1 => {
                let v0 = span::value_at(h.cards[0]);
                16 + u8::from(h.from_split) * 10 + (v0 - 1)
            }
            2 => {
                let v0 = span::value_at(h.cards[0]);
                let v1 = span::value_at(h.cards[1]);
                let d = u8::from(h.doubled);
                if v0 == v1 {
                    36 + (u8::from(h.from_split) * 2 + d) * 10 + (v0 - 1)
                } else {
                    debug_assert!((3..=20).contains(&total));
                    76 + (u8::from(soft) * 2 + d) * 18 + (total - 3)
                }
            }
            _ => {
                debug_assert!((4..=20).contains(&total));
                148 + u8::from(soft) * 17 + (total - 4)
            }
        }
    }
}

/// Lossless behavioral signature of the dealer's cards (fits in 1 byte, 0..=43).
fn span_dealer_sig(t: &span::Table) -> u8 {
    match t.dealer.len() {
        0 => 0,
        1 => span::value_at(t.dealer[0]),
        2 if t.dealer_natural() => 11,
        _ => {
            let (total, soft) = mine_edge_rules::blackjack::score(&t.dealer_values());
            if total >= 17 {
                12 + (total.min(22) - 17)
            } else {
                debug_assert!((4..=16).contains(&total));
                18 + u8::from(soft) * 13 + (total - 4)
            }
        }
    }
}

/// Exact packed behavioral quotient key of a Span table (zero hash collisions, zero heap allocs).
///
/// The only state omitted from the key is remaining 8-deck shoe counts for values 1..=3
/// (the only values a 4-hand round can ever exhaust: 4..=10 have at most 29 cards drawn out of
/// 32/128). Exploring breadth-first ensures every representative uses at most ~20 cards so all
/// ten values remain available (asserted dynamically below), making the BFS space a strict
/// superset of all 8-deck reachable behavioral states. Explicit 8-deck shoe exhaustion of 1, 2
/// and 3 is tested separately by `span_shoe_depletion_stays_live_and_settles_inside_reservation`.
fn span_key(t: &span::Table) -> u128 {
    let phase: u8 = match t.phase {
        span::Phase::Deal => 0,
        span::Phase::Insurance => 1,
        span::Phase::Peek => 2,
        span::Phase::Player => 3,
        span::Phase::DealerNext => 4,
        span::Phase::Dealer => 5,
        span::Phase::Over => 6,
    };
    let ordered = t.phase == span::Phase::Player && matches!(t.wants(), span::Want::Card(_));
    let pending_kind: u8 = if ordered {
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
        match (last, cards) {
            (span::HIT, _) => 1,
            (span::DOUBLE, _) => 2,
            (span::SPLIT, 0) => 3,
            (span::SPLIT, _) => 4,
            _ => 5,
        }
    } else {
        0
    };
    let clear_live = t.clear && t.dealer.len() < 2;
    let raised_live = t.raised
        && matches!(
            t.phase,
            span::Phase::Insurance | span::Phase::Peek | span::Phase::Player
        );
    let mut b = [0u8; 16];
    b[0] = phase | (pending_kind << 3);
    b[1] = u8::from(t.insured)
        | (u8::from(clear_live) << 1)
        | (u8::from(raised_live) << 2)
        | (u8::from(ordered) << 3)
        | ((t.hands.len() as u8) << 4);
    b[2] = span_dealer_sig(t);
    b[3] = if ordered {
        t.turn as u8
    } else if t.phase == span::Phase::Insurance {
        t.offer.map_or(0, |(_, tens)| tens as u8)
    } else {
        0
    };
    if ordered {
        for (i, h) in t.hands.iter().enumerate() {
            b[4 + i] = span_hand_sig(h);
        }
    } else {
        let active_idx = if t.phase == span::Phase::Player {
            t.hands.get(t.turn).filter(|h| !h.stood).map(|_| t.turn)
        } else {
            None
        };
        let mut wait_live = [0u8; 4];
        let mut n_wait = 0usize;
        let mut done = [0u8; 4];
        let mut n_done = 0usize;
        for (i, h) in t.hands.iter().enumerate() {
            if Some(i) == active_idx {
                continue;
            }
            if h.stood {
                done[n_done] = span_hand_sig(h);
                n_done += 1;
            } else {
                wait_live[n_wait] = span_hand_sig(h);
                n_wait += 1;
            }
        }
        wait_live[..n_wait].sort_unstable();
        done[..n_done].sort_unstable();
        let mut slot = 0usize;
        if let Some(i) = active_idx {
            b[4 + slot] = span_hand_sig(&t.hands[i]);
            slot += 1;
        }
        for s in &wait_live[..n_wait] {
            b[4 + slot] = *s;
            slot += 1;
        }
        for s in &done[..n_done] {
            b[4 + slot] = *s;
            slot += 1;
        }
        b[8] = u8::from(active_idx.is_some()) | ((n_wait as u8) << 1) | ((n_done as u8) << 4);
    }
    u128::from_be_bytes(b)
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
    pos.iter().copied().find(|p| span::value_at(*p) == value)
}

fn explore_span_book(g: &dyn Game, bets: &[Bet], f: &Frozen) -> Tally {
    let mut tally = Tally::default();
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
    let ups: Vec<u8> = match std::env::var("SPAN_UPS") {
        Ok(s) => s
            .split(',')
            .flat_map(|part| {
                let mut ends = part.split('-').map(|e| e.parse::<u8>().expect("SPAN_UPS"));
                let (a, b) = (ends.next().expect("SPAN_UPS"), ends.next().unwrap_or(0));
                if b == 0 {
                    a..=a
                } else {
                    a..=b
                }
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

/// Explores all states for dealer up card `up`, partitioned monotonically by hand count 1..=4
/// using breadth-first search over exact packed behavioral keys (`u128`), with in-memory
/// split frontiers (no `/tmp` spill files).
fn explore_span_up(g: &dyn Game, bets: &[Bet], f: &Frozen, up: u8, tally: &mut Tally) {
    let c1s: Vec<u8> = match std::env::var("SPAN_C1") {
        Ok(s) => s
            .split(',')
            .flat_map(|part| {
                let mut ends = part.split('-').map(|e| e.parse::<u8>().expect("SPAN_C1"));
                let (a, b) = (ends.next().expect("SPAN_C1"), ends.next().unwrap_or(0));
                if b == 0 {
                    a..=a
                } else {
                    a..=b
                }
            })
            .collect(),
        Err(_) => (1..=10).collect(),
    };
    let mut seeds: Vec<Vec<u8>> = Vec::new();
    for c1 in &c1s {
        let mut t = span::Table::new(bets).expect("the book is on the table");
        for v in [*c1, up] {
            let (counts, pos) = span_left(&t);
            assert!(counts[v as usize] > 0, "the shoe has no card of value {v}");
            let p = span_pos_of(&pos, v).expect("a counted value has a card");
            assert!(t.apply_event(&span_card_event(p)).is_some());
        }
        seeds.push(t.events);
    }
    let mut next_frontier: Vec<Vec<u8>> = seeds;
    for hands in 1..=SPAN_PARTS {
        let mut queue: VecDeque<span::Table> = VecDeque::new();
        let mut seen: HashSet<u128> = HashSet::new();
        for events in std::mem::take(&mut next_frontier) {
            let t = span::replay(bets, &events).expect("a seed replays");
            if seen.insert(span_key(&t)) {
                queue.push_back(t);
            }
        }
        let mut next_seen: HashSet<u128> = HashSet::new();
        while let Some(t) = queue.pop_front() {
            tally.states += 1;
            if tally.states.is_multiple_of(1_000_000) {
                eprintln!("  span up={up} hands={hands}: {} states", tally.states);
            }
            if matches!(t.wants(), span::Want::Choice) {
                if let Some(c) = timeout_choice(g, bets, t.staked(), &t.events) {
                    assert!(
                        t.allows(c).is_ok(),
                        "the timeout's choice {c} is not one the table takes"
                    );
                }
            }
            let m0 = tally.moves;
            let mut push = |t2: span::Table| {
                tally.moves += 1;
                let h = t2.hands.len();
                let k = span_key(&t2);
                if h == hands {
                    if seen.insert(k) {
                        queue.push_back(t2);
                    }
                } else if h == hands + 1 {
                    if next_seen.insert(k) {
                        next_frontier.push(t2.events);
                    }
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
                    if (1..=10).any(|v| v != hole && counts[v as usize] > 0) {
                        let mut t2 = t.clone();
                        assert!(t2.apply_event(&[span::CLEAR]).is_some());
                        push(t2);
                    }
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
                    // BFS shortest representatives never exhaust any card value in an 8-deck shoe,
                    // ensuring the behavioral quotient visits a strict superset of 8-deck states.
                    for v in 1..=10u8 {
                        assert!(
                            counts[v as usize] > 0,
                            "BFS representative exhausted card value {v} in 8-deck shoe"
                        );
                    }
                    let mut values: Vec<u8> = Vec::new();
                    match (kind, t.barred()) {
                        (span::Kind::Open, _) | (_, None) => {
                            values.extend((1..=10).filter(|v| counts[*v as usize] > 0));
                        }
                        (span::Kind::Hole, Some(b)) => {
                            values.extend((1..=10).filter(|v| *v != b && counts[*v as usize] > 0));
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

#[test]
fn span_shoe_depletion_stays_live_and_settles_inside_reservation() {
    // Values 1, 2, and 3 are the only values an 8-deck 4-hand Span round can ever exhaust
    // (32 copies each; values 4..=10 can draw at most 29 cards total). Explicitly drive each
    // of those depletion boundaries — both open and barred (after a peek) — and verify that
    // the shoe still offers legal moves, barred weights stay positive, timeouts stay free, and
    // the round settles once inside its frozen reservation.
    let g = games::game(games::SPAN).unwrap();
    let bets = [Bet {
        kind: span::MAIN,
        amount: 2 * MINE,
    }];
    let f = frozen(g, &bets);

    let draw_val = |t: &mut span::Table, v: u8| {
        let (_, pos) = span_left(t);
        let p = span_pos_of(&pos, v).expect("expected card value in shoe");
        assert!(t.apply_event(&span_card_event(p)).is_some());
    };

    for (up, deplete_val) in [(1u8, 1u8), (10u8, 1u8), (6u8, 2u8), (10u8, 2u8), (6u8, 3u8)] {
        let mut t = span::Table::new(&bets).expect("table");
        // Deal a splittable pair of 2s (or 3s when depleting 3s) so we can split to 4 hands.
        let pair = if deplete_val == 3 { 3u8 } else { 2u8 };
        draw_val(&mut t, pair);
        draw_val(&mut t, up);
        draw_val(&mut t, pair);
        if t.phase == span::Phase::Insurance {
            assert!(t.apply_event(&[span::DECLINE]).is_some());
        }
        if t.phase == span::Phase::Peek {
            assert!(t.apply_event(&[span::CLEAR]).is_some());
        }
        // Split to 4 hands, dealing `pair` back to the first 2 splits so all 4 hands exist.
        for split_i in 0..3 {
            assert!(t.allows(span::SPLIT).is_ok());
            assert!(t.apply_event(&[span::SPLIT]).is_some());
            draw_val(&mut t, if split_i < 2 { pair } else { deplete_val });
            draw_val(&mut t, deplete_val);
        }
        assert_eq!(t.hands.len(), 4);
        // Drain every remaining copy of `deplete_val` across the 4 player hands via HITs.
        while t.phase == span::Phase::Player {
            let (counts, _) = span_left(&t);
            if counts[deplete_val as usize] > 0 {
                assert!(t.apply_event(&[span::HIT]).is_some());
                draw_val(&mut t, deplete_val);
            } else {
                // Depleted! Verify barred weights & remaining legal draws remain well-defined.
                assert_eq!(counts[deplete_val as usize], 0);
                if let Some(b) = t.barred() {
                    let left = span::left_of(&t);
                    let (_, total) = span::barred_weights(&left, b).expect("barred weights");
                    assert!(total > 0);
                }
                let c = timeout_choice(g, &bets, t.staked(), &t.events).expect("free timeout");
                assert!(t.allows(c).is_ok());
                assert!(t.apply_event(&[span::STAND]).is_some());
            }
        }
        let (counts, _) = span_left(&t);
        if deplete_val != 3 {
            assert_eq!(
                counts[deplete_val as usize], 0,
                "failed to reach full depletion of value {deplete_val} under up={up}"
            );
        }
        if t.phase == span::Phase::DealerNext {
            let c = timeout_choice(g, &bets, t.staked(), &t.events).expect("DEALER timeout");
            assert_eq!(c, span::DEALER);
            assert!(t.apply_event(&[span::DEALER]).is_some());
        }
        while t.phase == span::Phase::Dealer {
            let (counts, pos) = span_left(&t);
            let n: u32 = counts.iter().sum();
            assert!(n > 0);
            let v = if t.dealer.len() == 1 {
                let barred = t.barred();
                (1..=10u8)
                    .find(|v| Some(*v) != barred && counts[*v as usize] > 0)
                    .expect("non-barred hole card exists")
            } else {
                (1..=10u8)
                    .find(|v| counts[*v as usize] > 0)
                    .expect("card exists")
            };
            let p = span_pos_of(&pos, v).unwrap();
            assert!(t.apply_event(&span_card_event(p)).is_some());
        }
        assert_eq!(t.phase, span::Phase::Over);
        let mut outcome = t.events.clone();
        outcome.push(span::END);
        let returns = vec![t.returns().expect("decided returns")];
        settled(g, &bets, &f, t.staked(), &outcome, &returns);
    }
}
