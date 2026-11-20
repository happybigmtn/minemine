//! Property tests for every casino game's rules module (HANDOFF.md section 7, item 28):
//!
//! - **The reserved worst case holds.** For a book the engine quotes, no settlement — over every
//!   outcome a round of one draw can come to and every strike of its lightning tables, over
//!   playouts of random legal choices for a round of steps, and over every `(fell, off)` a shared
//!   ladder's record can carry — returns more than `most_stake + max_profit`, what the kernel
//!   reserved at acceptance.
//! - **Every bet kind is reachable.** Every id in a game's catalogue is checked and quoted like
//!   any book, and returns more than its stake on at least one outcome the game can produce:
//!   an enumerated outcome for a round of one draw or the ladder, a crafted flip run for
//!   Equinox, and playouts for Ridge.
//!
//! Books and playouts are deterministic (a splitmix64 stream), so a failure reproduces exactly.

use std::collections::BTreeMap;

use mine_core::{keccak256, Hash};
use mine_house::draw::{self, Draws};
use mine_house::games::{
    self, Bet, BACCARAT, CRAPS, DRAGON_TIGER, EQUINOX, EVERMORE, MOST_BETS, POUR, QUANTUM, REACH,
    ROULETTE, SPAN, VANE,
};
use mine_house::round::{self, Quote};
use mine_house::rules::{ladder_outcome, Entry, Game, Step, Timeout};

/// A deterministic stream for books, stakes and choices.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A book of distinct catalogue kinds at random whole-quantum stakes, each at least
/// `LEAST_BET` and the book far under `MOST_STAKE`.
fn random_book(g: &dyn Game, rng: &mut Rng) -> Vec<Bet> {
    let cat = g.catalogue();
    if cat.is_empty() {
        return Vec::new();
    }
    let cap = cat.len().min(MOST_BETS);
    let n = 1 + rng.below(cap as u64) as usize;
    let mut idx: Vec<usize> = (0..cat.len()).collect();
    for i in 0..n {
        let j = i + rng.below((cat.len() - i) as u64) as usize;
        idx.swap(i, j);
    }
    idx[..n]
        .iter()
        .map(|&i| Bet {
            kind: cat[i].kind,
            // 0.1 MINE to ~200 MINE, a whole number of hundredths.
            amount: QUANTUM * (10u128 + u128::from(rng.below(20_000))),
        })
        .collect()
}

/// Every strike vector a round can carry: 1, or one of a table's multiples, per table.
fn strike_combos(g: &dyn Game) -> Vec<Vec<u32>> {
    let mut all = vec![Vec::new()];
    for l in g.tempers() {
        let mut next = Vec::new();
        for v in &all {
            let mut calm = v.clone();
            calm.push(1);
            next.push(calm);
            for (m, _) in l.multiples {
                let mut struck = v.clone();
                struck.push(*m);
                next.push(struck);
            }
        }
        all = next;
    }
    all
}

/// Per catalogue kind of a round of one draw, the most one struck return can be as a multiple
/// of the stake: `(pays + 1) x largest`, the chain's own top-return bound (`rules::top_struck`).
fn cap_factors(g: &dyn Game, cat: &[Entry]) -> BTreeMap<u64, u128> {
    cat.iter()
        .map(|e| {
            let largest = g
                .temper(e.kind)
                .and_then(|t| g.tempers().get(t))
                .map_or(1, |l| u128::from(l.largest()));
            (e.kind, e.pays.saturating_add(1).saturating_mul(largest))
        })
        .collect()
}

/// A settlement's total return, strikes applied as the chain applies them, against what the
/// quote reserved (`most_stake` of stake, `max_profit` of profit), and each bet against its own
/// top return after its table's largest multiple.
fn assert_within(
    g: &dyn Game,
    bets: &[Bet],
    q: &Quote,
    returns: &[u128],
    strikes: &[u32],
    caps: &BTreeMap<u64, u128>,
    what: &str,
) {
    let per = round::multiples(g, bets, strikes);
    let struck = round::strike_returns(bets, &per, returns.to_vec())
        .unwrap_or_else(|| panic!("{what}: struck returns overflow"));
    for (b, r) in bets.iter().zip(&struck) {
        if let Some(f) = caps.get(&b.kind) {
            let cap = b.amount.saturating_mul(*f);
            assert!(
                *r <= cap,
                "{what}: bet {} returned {r}, over its cap {cap}",
                b.kind
            );
        }
    }
    let got = struck
        .iter()
        .try_fold(0u128, |a, r| a.checked_add(*r))
        .expect("a settlement's returns sum");
    let most = q
        .most_stake
        .checked_add(q.max_profit)
        .expect("the reserved worst case sums");
    assert!(
        got <= most,
        "{what}: returned {got} over the reserved {most} \
         (stake {}, most_stake {}, max_profit {})",
        q.stake,
        q.most_stake,
        q.max_profit
    );
}

fn quote_or_skip(g: &dyn Game, bets: &[Bet]) -> Option<Quote> {
    // `quote` is the authority: it runs `check` and then holds the aggregate reservation to
    // `TOP_RETURN`, which can still refuse a checked book — a stepped game's struck-worst
    // bound is whole-book and loose (`round::struck_worst`; see
    // `a_checked_book_may_still_be_refused`). Such a book is never placed, so it is skipped.
    round::quote_by(g, bets).ok()
}

/// The games whose round is one draw, played through `open`/`settle` (Evermore's ladder is
/// covered by `the_ladder_stays_within_the_reserved_worst`).
fn one_draw_ids() -> [u32; 6] {
    [
        ROULETTE.0,
        DRAGON_TIGER.0,
        BACCARAT.0,
        REACH.0,
        POUR.0,
        VANE.0,
    ]
}

/// The choices a round takes now, as `(choice, what it adds to the stake)`: the game's own
/// legality check, through its replayed state where it has one (probing `raise` re-parses the
/// whole shown history per choice).
fn legal_choices(g: &dyn Game, bets: &[Bet], stake: u128, shown: &[u8]) -> Vec<(u8, u128)> {
    let probe = |allows: &dyn Fn(u8) -> Result<u128, &'static str>| {
        (0u16..=255)
            .filter_map(|c| allows(c as u8).ok().map(|a| (c as u8, a)))
            .collect()
    };
    match g.id().0 {
        x if x == CRAPS.0 => mine_house::games::craps::replay(bets, shown)
            .map(|t| probe(&|c| t.allows(c)))
            .unwrap_or_default(),
        x if x == SPAN.0 => mine_house::games::span::replay(bets, shown)
            .map(|t| probe(&|c| t.allows(c)))
            .unwrap_or_default(),
        x if x == EQUINOX.0 => mine_house::games::equinox::replay(bets, shown)
            .map(|d| d.choices().into_iter().map(|c| (c, 0)).collect())
            .unwrap_or_default(),
        _ => probe(&|c| g.raise(bets, stake, shown, c)),
    }
}

/// Stepped rounds stay within the reserved worst case over random legal playouts, and every
/// bet a playout settles is recorded as won when it returns more than its stake.
#[allow(clippy::too_many_arguments)]
fn play_stepped(
    g: &dyn Game,
    bets: &[Bet],
    q: &Quote,
    seed: &Hash,
    round_no: u64,
    rng: &mut Rng,
    won: &mut BTreeMap<u64, bool>,
    caps: &BTreeMap<u64, u128>,
) -> Result<(), String> {
    let strikes = draw::strikes(seed, round_no, g.tempers());
    let mut step = g
        .open(
            bets,
            &mut Draws::new(*seed, round_no, 0).with_strikes(&strikes),
        )
        .ok_or("open returned no step")?;
    let mut stake = q.stake;
    let mut s = 1u32;
    loop {
        match step {
            Step::Done { outcome, returns } => {
                assert_eq!(
                    g.settle(bets, &outcome),
                    Some(returns.clone()),
                    "a settled record must replay to its returns"
                );
                assert_within(g, bets, q, &returns, &strikes, caps, "stepped");
                for (b, r) in bets.iter().zip(&returns) {
                    if *r > b.amount {
                        won.insert(b.kind, true);
                    }
                }
                return Ok(());
            }
            Step::Open { shown, .. } => {
                let legal = legal_choices(g, bets, stake, &shown);
                // One time in six take the game's own timeout choice, as the chain does when
                // the decision window closes; it must add nothing to the stake.
                let timeout = match g.timeout(bets, &shown) {
                    Timeout::Choose(c)
                        if rng.below(100) < 18 && legal.iter().any(|&(x, a)| x == c && a == 0) =>
                    {
                        Some(c)
                    }
                    _ => None,
                };
                let choice = match timeout {
                    Some(c) => c,
                    None => {
                        if legal.is_empty() {
                            return Err(format!("no legal choice at step {s}"));
                        }
                        let (c, add) = legal[rng.below(legal.len() as u64) as usize];
                        stake = stake.checked_add(add).ok_or("the stake overflowed")?;
                        assert!(
                            stake <= q.most_stake,
                            "stake {stake} over the reserved most_stake {}",
                            q.most_stake
                        );
                        c
                    }
                };
                let sd = keccak256(
                    &[seed.as_slice(), &round_no.to_be_bytes(), &s.to_be_bytes()].concat(),
                );
                step = g
                    .act(
                        bets,
                        stake,
                        &shown,
                        choice,
                        &mut Draws::new(sd, round_no, s).with_strikes(&strikes),
                    )
                    .ok_or_else(|| format!("act refused choice {choice} that raise allowed"))?;
                s += 1;
                if s > 2_000 {
                    return Err("the round did not end in 2,000 steps".into());
                }
            }
        }
    }
}

/// A single-kind book at a plain stake.
fn solo(kind: u64) -> Vec<Bet> {
    vec![Bet {
        kind,
        amount: QUANTUM * 20,
    }]
}

#[test]
fn one_draw_settlements_stay_within_the_reserved_worst() {
    for &g in games::REGISTRY.0 {
        if !one_draw_ids().contains(&g.id().0) {
            continue;
        }
        let cat = g.catalogue();
        let caps = cap_factors(g, &cat);
        let outcomes = g.outcomes();
        assert!(!outcomes.is_empty(), "{} declares no outcomes", g.name());
        let combos = strike_combos(g);
        let mut rng = Rng::new(u64::from(g.id().0));
        let mut checked = 0usize;
        for _ in 0..48 {
            let bets = random_book(g, &mut rng);
            let Some(q) = quote_or_skip(g, &bets) else {
                continue;
            };
            checked += 1;
            for o in &outcomes {
                let returns = g
                    .settle(&bets, o)
                    .unwrap_or_else(|| panic!("{}: a declared outcome does not settle", g.name()));
                for strike in &combos {
                    assert_within(
                        g,
                        &bets,
                        &q,
                        &returns,
                        strike,
                        &caps,
                        &format!("{} on {:?} struck {strike:?}", g.name(), o),
                    );
                }
            }
        }
        assert!(checked > 0, "{}: no book quoted", g.name());
        // And the draw the chain makes lands on a settling outcome inside the same bound.
        for book in 0..4 {
            let bets = random_book(g, &mut rng);
            let Some(q) = quote_or_skip(g, &bets) else {
                continue;
            };
            for i in 0..120u64 {
                let seed =
                    keccak256(&[b"draupnir/proptests".as_slice(), &i.to_be_bytes()].concat());
                let round_no = book * 1_000 + i;
                let strikes = draw::strikes(&seed, round_no, g.tempers());
                let Some(Step::Done { outcome, returns }) =
                    round::open_struck(g, round_no, &bets, &seed, &strikes)
                else {
                    panic!("{}: a one-draw round did not end at once", g.name());
                };
                assert_eq!(
                    g.settle(&bets, &outcome),
                    Some(returns.clone()),
                    "{}: the drawn outcome does not replay",
                    g.name()
                );
                assert_within(g, &bets, &q, &returns, &strikes, &caps, "drawn");
            }
        }
    }
}

#[test]
fn stepped_rounds_stay_within_the_reserved_worst() {
    for (game, rounds) in [(CRAPS, 160u64), (SPAN, 160), (EQUINOX, 160)] {
        let g = games::game(game).unwrap();
        let mut rng = Rng::new(u64::from(game.0));
        let mut won: BTreeMap<u64, bool> = BTreeMap::new();
        let mut played = 0usize;
        for r in 0..rounds {
            let bets = random_book(g, &mut rng);
            let Some(q) = quote_or_skip(g, &bets) else {
                continue;
            };
            played += 1;
            let seed =
                keccak256(&[b"draupnir/proptests/stepped".as_slice(), &r.to_be_bytes()].concat());
            play_stepped(g, &bets, &q, &seed, r, &mut rng, &mut won, &BTreeMap::new())
                .unwrap_or_else(|e| panic!("{} round {r}: {e}", g.name()));
        }
        assert!(played > 0, "{}: no book quoted", g.name());
        // Span's one bet, the main hand, must win within the playouts too.
        if game == SPAN {
            assert!(
                won.contains_key(&0),
                "span: the main bet never won in {played} hands"
            );
        }
    }
}

#[test]
fn the_ladder_stays_within_the_reserved_worst() {
    let g = games::game(EVERMORE).unwrap();
    let cat = g.catalogue();
    let caps = cap_factors(g, &cat);
    let top = g.top();
    let outcomes = g.outcomes();
    assert!(!outcomes.is_empty());
    let mut rng = Rng::new(u64::from(EVERMORE.0));
    // Every declared outcome and every `(fell, off)` a record can carry, over random books.
    for _ in 0..10 {
        let bets = random_book(g, &mut rng);
        let Some(q) = quote_or_skip(g, &bets) else {
            continue;
        };
        for o in &outcomes {
            let returns = g.settle(&bets, o).expect("a declared outcome settles");
            assert_within(g, &bets, &q, &returns, &[], &caps, "ladder outcome");
        }
        // The book's own intermediate leaves (`shared_prefix_returns`) are returns the kernel
        // reserves beside the outcomes: none may pass the book's reserved worst case either.
        if let Some(prefixes) = g.shared_prefix_returns(&bets) {
            let most = q.most_stake + q.max_profit;
            for p in prefixes {
                assert!(p <= most, "a prefix return {p} over the reserved {most}");
            }
        }
        for fell in std::iter::once(None).chain((1..=top).map(Some)) {
            for off in std::iter::once(None).chain((0..=top).map(Some)) {
                let o = ladder_outcome(fell, off);
                if let Some(returns) = g.settle(&bets, &o) {
                    assert_within(g, &bets, &q, &returns, &[], &caps, "ladder grid");
                }
            }
        }
    }
}

#[test]
fn every_catalogue_kind_is_reachable() {
    let mut missing: Vec<String> = Vec::new();
    for &g in games::REGISTRY.0 {
        let cat = g.catalogue();
        assert!(!cat.is_empty(), "{}: empty catalogue", g.name());
        let outcomes = g.outcomes();
        for e in &cat {
            let bets = solo(e.kind);
            // A catalogue kind must check and quote like any book.
            let Some(q) = quote_or_skip(g, &bets) else {
                missing.push(format!(
                    "{} kind {} ({}): refused",
                    g.name(),
                    e.kind,
                    e.label
                ));
                continue;
            };
            assert_eq!(q.stake, bets[0].amount);
            if outcomes.is_empty() {
                // Stepped games are covered by their playouts below.
                continue;
            }
            // The kind must return more than its stake on at least one outcome it can produce.
            let wins = outcomes.iter().any(|o| {
                g.settle(&bets, o)
                    .and_then(|r| r.first().copied())
                    .is_some_and(|r| r > bets[0].amount)
            });
            if !wins {
                missing.push(format!(
                    "{} kind {} ({}): never returns more than its stake",
                    g.name(),
                    e.kind,
                    e.label
                ));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "unreachable bets:\n{}",
        missing.join("\n")
    );
}

/// Equinox's catalogue is reachable by construction: for each kind, the flip run that carries
/// it to its rung (or one flip for a struck bet), then TAKE, is an outcome the game settles.
#[test]
fn every_equinox_kind_wins_on_its_flip_run() {
    use mine_house::games::equinox::{bet_of, struck_of, END, STRUCK_TOP, TAKE, TAKE_MARK, TOP};
    let g = games::game(EQUINOX).unwrap();
    let amount = QUANTUM * 20;
    for e in g.catalogue() {
        let bets = [Bet {
            kind: e.kind,
            amount,
        }];
        let (face, rung, top) = match struck_of(e.kind) {
            Some(f) => (f, 1, STRUCK_TOP),
            None => {
                let (f, r) = bet_of(e.kind).expect("a catalogue kind names a bet");
                (f, r, TOP)
            }
        };
        let mut shown = Vec::new();
        for _ in 0..rung {
            shown.push(face);
        }
        if rung < top {
            shown.push(TAKE_MARK + TAKE);
        }
        shown.push(END);
        let returns = g
            .settle(&bets, &shown)
            .unwrap_or_else(|| panic!("kind {} does not settle", e.kind));
        assert!(
            returns[0] > amount,
            "kind {} ({}): the flip run returns {} on {amount}",
            e.kind,
            e.label,
            returns[0]
        );
    }
}

/// Demonstrated divergence (docs/build/reviews/rules-proptests.md): `round::check` accepts a
/// book that `round::quote_by` refuses. Equinox's struck-worst bound for a round of steps is
/// the whole book's worst return times the largest strike multiple, though only the struck
/// bet's return is multiplied; with streak bets beside a struck flip the bound over-reserves
/// past `TOP_RETURN` and the book is refused. Fail-safe — it over-reserves, never under-pays —
/// but the per-bet gate and the quote disagree.
#[test]
fn a_checked_book_may_still_be_refused() {
    let g = games::game(EQUINOX).unwrap();
    let m = |n: u128| QUANTUM * n;
    let bets = vec![
        Bet {
            kind: 101,
            amount: m(4_607),
        },
        Bet {
            kind: 12,
            amount: m(14_902),
        },
        Bet {
            kind: 16,
            amount: m(18_210),
        },
        Bet {
            kind: 17,
            amount: m(8_046),
        },
        Bet {
            kind: 19,
            amount: m(14_855),
        },
    ];
    assert!(round::check(g, &bets).is_ok(), "the book checks");
    assert!(
        round::quote_by(g, &bets).is_err(),
        "and the quote refuses it: the struck-worst bound reserves ~5x the book's true worst"
    );
}

/// Ridge's catalogue is reached by playouts: every kind must win (return more than its stake)
/// within a bounded number of hands played through the game's own choices.
#[test]
fn every_ridge_kind_wins_within_bounded_hands() {
    let g = games::game(CRAPS).unwrap();
    let mut won: BTreeMap<u64, bool> = BTreeMap::new();
    let mut rng = Rng::new(0xC2A6);
    let mut hands = 0u64;
    'outer: for e in g.catalogue() {
        let bets = solo(e.kind);
        let Some(q) = quote_or_skip(g, &bets) else {
            panic!(
                "kind {} ({}): a catalogue bet does not quote",
                e.kind, e.label
            );
        };
        for h in 0..600u64 {
            hands += 1;
            let seed = keccak256(
                &[
                    b"draupnir/proptests/ridge".as_slice(),
                    &e.kind.to_be_bytes(),
                    &h.to_be_bytes(),
                ]
                .concat(),
            );
            play_stepped(
                g,
                &bets,
                &q,
                &seed,
                hands,
                &mut rng,
                &mut won,
                &BTreeMap::new(),
            )
            .unwrap_or_else(|err| panic!("kind {} hand {h}: {err}", e.kind));
            if won.contains_key(&e.kind) {
                continue 'outer;
            }
        }
        panic!("kind {} ({}): no win in 600 hands", e.kind, e.label);
    }
}
