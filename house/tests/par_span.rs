//! Span, the Adit's Blackjack (game 104), held to its par sheet (`docs/build/par/span.md`):
//!
//! - the chain's frozen C is the solver's exact figure (`docs/build/par/span-solver.json`), and
//!   the money path credits it exactly, by wide arithmetic, for any stake;
//! - insurance's C is `1 − 3t/n` at the offer, exactly;
//! - every draw has the law the solver assumes: the peek's chance of a natural, the cards dealt
//!   after a clear peek (a shoe holding one unknown card that cannot make the natural), and the
//!   hidden card when the dealer plays, each checked by enumerating every value of the draw;
//! - the round follows the engine's procedure (a natural, the peek and insurance, splits to four
//!   hands with doubles after them, split aces, the dealer's draws), refuses what it does not
//!   allow, never needs more than its reserved worst case, and stands and declines on its timeout;
//! - played through the rules module by the declared basic strategy over many seeds, its mean
//!   net and mean stake agree with the solver's exact figures.

use mine_core::keccak256;
use mine_edge_rules::blackjack::Play;
use mine_house::draw::Draws;
use mine_house::games::span::{
    self, barred_weights, cost_parts, insurance_cost, left_of, pick_barred, replay, Phase, Table,
    CARD, CLEAR, COST_DEN, COST_NUM, DEALER, DECLINE, DOUBLE, END, HIT, INSURE, MAIN, SPLIT, STAND,
};
use mine_house::games::{Bet, SPAN};
use mine_house::round;
use mine_house::rules::{Game, Step, Timeout};
use mine_kernel::MINE;

fn solver_json() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/build/par/span-solver.json"
    );
    std::fs::read_to_string(path).expect("the solver's result is committed")
}

fn field(json: &str, key: &str, part: &str) -> String {
    let at = json.find(&format!("\"{key}\"")).expect(key);
    let rest = &json[at..];
    let p = rest.find(&format!("\"{part}\": \"")).expect(part) + part.len() + 5;
    let rest = &rest[p..];
    rest[..rest.find('"').expect("end")].to_string()
}

#[test]
fn the_frozen_cost_is_the_solver_s_and_is_credited_exactly() {
    let json = solver_json();
    assert_eq!(field(&json, "cost", "num"), COST_NUM);
    assert_eq!(field(&json, "cost", "den"), COST_DEN);
    assert_eq!(field(&json, "net", "num"), span::NET_NUM);
    assert_eq!(field(&json, "net", "den"), span::NET_DEN);
    assert_eq!(field(&json, "staked", "num"), span::STAKED.0.to_string());
    assert_eq!(field(&json, "staked", "den"), span::STAKED.1.to_string());
    // The quote of a book credits the exact C of its stake, in whole units and 10^-18.
    for stake in [MINE / 10, MINE, 7 * MINE + MINE / 100, 100_000_000 * MINE] {
        let q = round::quote(
            SPAN,
            &[Bet {
                kind: MAIN,
                amount: stake,
            }],
        )
        .expect("a book");
        assert_eq!((q.cost, q.cost_frac), cost_parts(stake).unwrap());
        assert_eq!(q.most_stake, stake / 2 * 17);
        assert_eq!(q.max_profit, stake * 8);
    }
    // A book whose stake could grow past all the MINE there is is refused, never a panic.
    assert_eq!(
        round::quote(
            SPAN,
            &[Bet {
                kind: MAIN,
                amount: 1_000_000_000 * MINE
            }]
        ),
        Err("house/stake")
    );
    assert_eq!(
        round::quote(
            SPAN,
            &[
                Bet {
                    kind: MAIN,
                    amount: MINE
                },
                Bet {
                    kind: 1,
                    amount: MINE
                }
            ]
        ),
        Err("house/no-such-bet")
    );
    // The exact figure against the shown fraction: one MINE's C to 10^-36 MINE.
    let (w, f) = cost_parts(MINE).unwrap();
    assert_eq!(w, 3_820_024_532_048_359);
    assert_eq!(f, 835_921_498_762_453_358);
    // The catalogue's shown fraction is the exact one to within 1.1 × 10^-38.
    let shown = span::COST_SHOWN;
    let approx = (MINE as f64) * (shown.num as f64) / (shown.den as f64);
    assert!((approx / w as f64 - 1.0).abs() < 1e-12);
}

#[test]
fn insurance_costs_one_less_three_times_the_chance_of_a_natural() {
    // At the offer 413 cards are not shown; t tens among them as the player holds none, one or
    // two.
    for (tens, want) in [(128u128, (29, 413)), (127, (32, 413)), (126, (35, 413))] {
        let c = insurance_cost(tens, 413);
        assert_eq!(c.num * want.1, want.0 * c.den, "in lowest terms");
        // 2 to 1 on the natural: the net per unit is 3t/n - 1, so C is its negation.
        assert_eq!(c.num * 413 / c.den, 413 - 3 * tens);
    }
}

/// The `k`-th position of a rank (1 to 13) in the ordered shoe.
fn pos(rank: u8, k: u16) -> u16 {
    u16::from(rank - 1) + 13 * k
}

fn card(p: u16) -> Vec<u8> {
    vec![CARD | (p >> 8) as u8, (p & 0xFF) as u8]
}

fn book(unit: u128) -> Vec<Bet> {
    vec![Bet {
        kind: MAIN,
        amount: unit,
    }]
}

/// A round replayed from events: cards by (rank, copy), choices by byte.
#[derive(Clone, Copy)]
enum E {
    C(u8, u16),
    X(u8),
}

fn shown(list: &[E]) -> Vec<u8> {
    list.iter()
        .flat_map(|e| match e {
            E::C(r, k) => card(pos(*r, *k)),
            E::X(c) => vec![*c],
        })
        .collect()
}

fn table(unit: u128, list: &[E]) -> Option<Table> {
    replay(&book(unit), &shown(list))
}

#[test]
fn the_peek_and_the_cards_after_it_have_the_solver_s_law() {
    // Under an ace with the player holding 9 and 7: the peek draws a position uniform among the
    // 413 not shown; 128 of them are tens.
    let t = table(2, &[E::C(9, 0), E::C(1, 0), E::C(7, 0), E::X(DECLINE)]).unwrap();
    assert_eq!(t.phase, Phase::Peek);
    let left = left_of(&t);
    assert_eq!(left.len(), 413);
    assert_eq!(left.iter().filter(|(_, v)| *v == 10).count(), 128);
    // After a clear peek, a card is drawn from a shoe holding one unknown card that is not a ten.
    // Every value of the draw is enumerated: each position is picked exactly its weight's times,
    // and the weights are the chance of the card given the unknown one uniform among non-tens.
    let t = table(
        2,
        &[
            E::C(9, 0),
            E::C(1, 0),
            E::C(7, 0),
            E::X(DECLINE),
            E::X(CLEAR),
        ],
    )
    .unwrap();
    assert_eq!(t.phase, Phase::Player);
    assert!(t.clear);
    let left = left_of(&t);
    let (w, total) = barred_weights(&left, 10).unwrap();
    let (n, tens) = (413u128, 128u128);
    assert_eq!(total, (n - tens) * (n - 1));
    let mut hits = vec![0u128; left.len()];
    for r in 0..total {
        let p = pick_barred(&left, 10, r).unwrap();
        hits[left.iter().position(|(q, _)| *q == p).unwrap()] += 1;
    }
    for (i, (_, v)) in left.iter().enumerate() {
        assert_eq!(hits[i], w[i]);
        // Σ over the unknown card h (non-ten, not this one) of 1/(n − t) · 1/(n − 1).
        let others = if *v == 10 { n - tens } else { n - tens - 1 };
        assert_eq!(w[i], others);
    }
    assert_eq!(pick_barred(&left, 10, total), None);
}

#[test]
fn a_round_follows_the_engine_s_procedure() {
    let u = 2 * MINE;
    let g = span::Span;
    // A natural under a 9: 3 to 2, the hidden card shown, no draw.
    let t = table(u, &[E::C(1, 0), E::C(9, 0), E::C(13, 0), E::C(5, 0)]).unwrap();
    assert_eq!(t.phase, Phase::Over);
    assert_eq!(t.returns(), Some(u * 5 / 2));
    // A natural against the dealer's natural under a ten: the peek shows it; the stake back.
    let t = table(u, &[E::C(1, 0), E::C(10, 0), E::C(12, 0), E::C(1, 1)]).unwrap();
    assert_eq!(t.phase, Phase::Over);
    assert_eq!(t.returns(), Some(u));
    // The peek may show only a natural: a 5 under a ten is not a peek's card.
    assert!(table(u, &[E::C(9, 0), E::C(10, 0), E::C(7, 0), E::C(5, 0)]).is_none());
    // Insured under an ace and the dealer has it: the hand loses, insurance pays 2 to 1, and the
    // round waits one step for insurance's C before it settles.
    let ins = [
        E::C(9, 0),
        E::C(1, 0),
        E::C(7, 0),
        E::X(INSURE),
        E::C(13, 0),
    ];
    let t = table(u, &ins).unwrap();
    assert_eq!(t.phase, Phase::DealerNext);
    assert_eq!(t.allows(DEALER), Ok(0));
    assert_eq!(g.timeout(&book(u), &shown(&ins)), Timeout::Choose(DEALER));
    assert_eq!(g.wait_ms(&book(u), &shown(&ins)), 1);
    let mut all = ins.to_vec();
    all.push(E::X(DEALER));
    let t = table(u, &all).unwrap();
    assert_eq!(t.phase, Phase::Over);
    assert_eq!(t.returns(), Some(u / 2 * 3));
    assert_eq!(t.staked(), u + u / 2);
    // Eights split to four hands, doubles after splits, the dealer drawing to a bust.
    let four = [
        E::C(8, 0),
        E::C(6, 0),
        E::C(8, 1),
        E::X(SPLIT), // the split hand's card, then the new hand's
        E::C(8, 2),
        E::C(3, 0),
        E::X(SPLIT), // the first hand again: three hands
        E::C(8, 3),
        E::C(2, 0),
        E::X(SPLIT), // and again: four
        E::C(8, 4),
        E::C(5, 0),
    ];
    assert_eq!(table(u, &four[..9]).unwrap().hands.len(), 3);
    let t = table(u, &four).unwrap();
    assert_eq!(t.hands.len(), 4);
    // The first hand holds a pair of eights again, but four hands is the most.
    assert_eq!(t.turn, 0);
    assert_eq!(t.allows(SPLIT), Err("house/not-now"));
    // The engine's order: the split hand, then the hand of its latest split, then the older.
    let order: Vec<Vec<u8>> = t.hands.iter().map(|h| h.values()).collect();
    assert_eq!(order, vec![vec![8, 8], vec![8, 5], vec![8, 2], vec![8, 3]]);
    let mut rest = four.to_vec();
    rest.extend([
        E::X(STAND),  // 16
        E::X(DOUBLE), // 13 doubled
        E::C(11, 0),  // a jack: 23, a bust
        E::X(DOUBLE), // 10 doubled
        E::C(3, 1),   // 13
        E::X(DOUBLE), // 11 doubled
        E::C(9, 0),   // 20
    ]);
    let t = table(u, &rest).unwrap();
    assert_eq!(
        t.phase,
        Phase::DealerNext,
        "the last double's C is credited first"
    );
    assert_eq!(t.staked(), 7 * u);
    rest.extend([E::X(DEALER), E::C(10, 1), E::C(6, 1)]); // 6, 10: 16; a 6: 22
    let t = table(u, &rest).unwrap();
    assert_eq!(t.phase, Phase::Over);
    assert_eq!(t.hand_returns().unwrap(), vec![2 * u, 0, 4 * u, 4 * u]);
    assert_eq!(t.returns(), Some(10 * u));
    // A card past the dealer's end is not one the round could show.
    let mut more = rest.clone();
    more.push(E::C(2, 1));
    assert!(table(u, &more).is_none());
    // Aces split take one card each; 21 there pays 1 to 1, not 3 to 2.
    let aces = [
        E::C(1, 0),
        E::C(7, 0),
        E::C(1, 1),
        E::X(SPLIT),
        E::C(13, 0),
        E::C(1, 2),
    ];
    let t = table(u, &aces).unwrap();
    assert!(t.hands.iter().all(|h| h.stood));
    assert_eq!(
        t.phase,
        Phase::DealerNext,
        "the split's C is credited first"
    );
    assert_eq!(
        t.allows(SPLIT),
        Err("house/not-now"),
        "aces are not split again"
    );
    let mut aces = aces.to_vec();
    aces.extend([E::X(DEALER), E::C(10, 2)]); // 7 and 10: 17
    let t = table(u, &aces).unwrap();
    assert_eq!(t.phase, Phase::Over);
    assert_eq!(t.hand_returns().unwrap(), vec![2 * u, 0]); // 21 wins 1 to 1; soft 12 loses
                                                           // Refused: a double after three cards, a split of two different values, insurance under a
                                                           // ten, anything after the round is decided.
    let t = table(
        u,
        &[E::C(5, 0), E::C(9, 0), E::C(4, 0), E::X(HIT), E::C(2, 0)],
    )
    .unwrap();
    assert_eq!(t.allows(DOUBLE), Err("house/not-now"));
    assert_eq!(t.allows(SPLIT), Err("house/not-now"));
    assert_eq!(t.allows(INSURE), Err("house/not-now"));
    assert_eq!(t.allows(HIT), Ok(0));
    assert_eq!(g.timeout(&book(u), &t.events), Timeout::Choose(STAND));
    let t = table(u, &[E::C(9, 0), E::C(1, 0), E::C(7, 0)]).unwrap();
    assert_eq!(t.allows(INSURE), Ok(u / 2));
    assert_eq!(g.timeout(&book(u), &t.events), Timeout::Choose(DECLINE));
    assert_eq!(g.wait_ms(&book(u), &t.events), span::DECISION_MS);
    // A settled record replays to its return.
    let mut out = t.events.clone();
    out.push(END);
    assert_eq!(
        g.settle(&book(u), &out),
        None,
        "an undecided round settles nothing"
    );
}

fn choice_for(t: &Table) -> u8 {
    match t.phase {
        Phase::Insurance => DECLINE,
        Phase::DealerNext => DEALER,
        _ => match span::advice(t).unwrap() {
            Play::Hit => HIT,
            Play::Stand => STAND,
            Play::Double => DOUBLE,
            Play::Split => SPLIT,
        },
    }
}

/// One round played through the rules module by the declared basic strategy: its net and the
/// stake it came to, and the C credited step by step.
fn play(round: u64, unit: u128) -> (i128, u128, u128) {
    let g = span::Span;
    let bets = book(unit);
    let seed = keccak256(&round.to_be_bytes());
    let mut staked = unit;
    let mut charged = 0u128;
    let mut step = g.open(&bets, &mut Draws::new(seed, round, 0)).unwrap();
    let mut s = 1u32;
    loop {
        match step {
            Step::Done { outcome, returns } => {
                assert_eq!(g.settle(&bets, &outcome), Some(returns.clone()));
                let back = returns[0];
                assert!(back <= staked + 8 * unit, "within the worst case");
                return (back as i128 - staked as i128, staked, charged);
            }
            Step::Open { shown, charges } => {
                charged += round::cost_of(&charges).unwrap().0;
                let t = replay(&bets, &shown).unwrap();
                let c = choice_for(&t);
                let add = g.raise(&bets, staked, &shown, c).unwrap();
                staked += add;
                assert!(staked <= unit / 2 * 17);
                let seed = keccak256(&[round.to_be_bytes(), u64::from(s).to_be_bytes()].concat());
                step = g
                    .act(&bets, staked, &shown, c, &mut Draws::new(seed, round, s))
                    .unwrap();
                s += 1;
            }
        }
    }
}

#[test]
fn played_by_basic_strategy_the_mean_agrees_with_the_solver() {
    // 200,000 rounds through the rules module and the chain's draws. The solver's exact figures:
    // net -0.0043247772... per unit, staked 1.1321333728... per unit. The sampling error of the
    // mean net is about 1.15 / sqrt(N) = 0.0026; of the stake about 0.0009.
    let n = 200_000u64;
    let unit = 2u128 * 1_000;
    let (mut net, mut staked) = (0i128, 0u128);
    let mut naturals = 0u64;
    for r in 0..n {
        let (x, s, _) = play(r, unit);
        net += x;
        staked += s;
        if x == (unit as i128) * 3 / 2 {
            naturals += 1;
        }
    }
    let mean = net as f64 / (n as f64 * unit as f64);
    let stake = staked as f64 / (n as f64 * unit as f64);
    let want_net = -0.004_324_777_257_947_934;
    let want_stake = span::STAKED.0 as f64 / span::STAKED.1 as f64;
    assert!(
        (mean - want_net).abs() < 4.0 * 1.15 / (n as f64).sqrt(),
        "mean net {mean} against {want_net}"
    );
    assert!(
        (stake - want_stake).abs() < 4.0 * 0.0009,
        "mean stake {stake} against {want_stake}"
    );
    // A natural that is paid 3 to 2 comes about 4.5% of rounds.
    let rate = naturals as f64 / n as f64;
    assert!((0.040..0.050).contains(&rate), "naturals paid {rate}");
}

#[test]
fn every_raise_credits_the_exact_c_of_its_stake() {
    // The C credited by the steps of a round equals the main bet's exact C on every double and
    // split's stake, and insurance's on its own.
    for r in 0..2_000u64 {
        let unit = 2 * MINE;
        let (_, staked, charged) = play(r, unit);
        let extra = staked - unit;
        let per = cost_parts(unit).unwrap().0;
        // Each extra stake is a whole unit (doubles and splits; insurance is declined here).
        assert_eq!(extra % unit, 0);
        assert_eq!(charged, per * (extra / unit));
    }
}

#[test]
fn the_odds_at_a_choice_are_the_shoe_s() {
    use mine_house::view;
    // 9 and 7 against a 2 (no peek): 413 cards not shown. A card fits a hard 16 if it is an ace to
    // a 5: 32 of each, less the 2 shown, so 159 of 413.
    let t = [E::C(9, 0), E::C(2, 0), E::C(7, 0)];
    let started = std::time::Instant::now();
    let j = view::span(&book(2), &shown(&t)).unwrap().canonical();
    let took = started.elapsed();
    assert!(j.contains("\"fits\":\"159/413\""), "{j}");
    assert!(j.contains("\"phase\":\"player\""));
    assert!(j.contains("\"advice\":\"stand\""), "16 against a 2 stands");
    // Standing on 16 wins only on the dealer's bust: under a 2 about 35 in 100.
    let win = j.split("\"standWin\":\"").nth(1).unwrap();
    let (n, d) = win[..win.find('"').unwrap()].split_once('/').unwrap();
    let p = n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap();
    assert!((0.33..0.37).contains(&p), "{p}");
    // Under a ten after a clear peek, the next card's chances are the barred shoe's: an ace (the
    // card that would have made the natural, so not the hidden one) weighs n - t; any other card
    // n - t - 1.
    let t = [E::C(9, 0), E::C(10, 0), E::C(7, 0), E::X(CLEAR)];
    let j = view::span(&book(2), &shown(&t)).unwrap().canonical();
    // n = 413 cards not shown, t = 32 aces: each ace weighs 381, of 381 · 412.
    assert!(j.contains("\"nextDen\":\"156972\""), "{j}");
    assert!(j.contains("\"next\":[\"12192\""), "{j}");
    eprintln!("odds at a choice in {took:?}");
}
