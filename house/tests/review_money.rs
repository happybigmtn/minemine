//! The money path review of 2026-11-15 (`docs/build/CASINO-GRILL.md`, "the house's money path")
//! in the casino layer, and lightning in the game interface (`docs/design/LIGHTNING.md`).
//!
//! - Finding 1: a Come alone used to hold three times its stake of house exposure for ever, with
//!   nothing charged: Ridge's timeout now takes down every bet still waiting at the near edge after
//!   `IDLE_MS`, and a round that only waits on the player is parked, not replayed every block.
//! - Finding 6: a round whose outcome is drawn settles on it whatever the kernel refused; it never
//!   goes back whole.
//! - Lightning: the strike drawn apart from the outcome; the struck worst case reserved; the cap
//!   after the multiple; a long shot by its struck top; exact C by enumeration over outcome and
//!   strike (`support/lightning.rs`), equal to the fixture's catalogue.

#[path = "support/bolt.rs"]
mod bolt;
#[path = "support/lightning.rs"]
mod lightning;

use bolt::{Bolt, Overcast, HIGH_STORM, LOW_CALM, LOW_STRUCK, NINE_STORM, TEMPERS};
use lightning::q;
use mine_house::draw::{self, Draws};
use mine_house::games::craps::{self, k, Fate, IDLE, IDLE_MS, SETTLE, TAKE};
use mine_house::games::CRAPS;
use mine_house::rules::{self, Game, Step, Timeout};
use mine_house::{round, Bet};
use mine_kernel::MINE;
use num_rational::BigRational;

fn seed(n: u64) -> mine_core::Hash {
    mine_core::keccak256(&n.to_be_bytes())
}

/// Finding 1, the reviewer's case turned round: a Come alone is still charged nothing, but once
/// its round has waited `IDLE_MS` with the Come at the near edge, the timeout rule takes it down
/// and the round settles at its stake, so it holds the house's exposure for half a minute, not for
/// ever.
#[test]
fn a_come_alone_comes_down_by_itself_after_a_short_wait() {
    let g = mine_house::games::game(CRAPS).unwrap();
    let stake = 1_000 * MINE;
    let bets = [Bet {
        kind: k::COME,
        amount: stake,
    }];
    let mut seen = std::collections::BTreeSet::new();
    let mut s = 0u64;
    while seen.len() < 36 {
        let step = g.open(&bets, &mut Draws::new(seed(s), 7, 0)).unwrap();
        s += 1;
        let Step::Open { shown, charges } = step else {
            panic!("a Come alone never settles on the come-out");
        };
        assert!(charges.is_empty());
        seen.insert(shown[0]);
        let t = craps::replay(&bets, &shown).unwrap();
        assert_eq!(t.lamps[0].fate, Fate::Waiting);
        assert_eq!(g.wait_ms(&bets, &shown), IDLE_MS, "it waits half a minute");
        assert_eq!(g.timeout(&bets, &shown), Timeout::Choose(IDLE));
        assert_eq!(g.raise(&bets, stake, &shown, IDLE), Ok(0));
        let done = g
            .act(&bets, stake, &shown, IDLE, &mut Draws::new(seed(s), 7, 1))
            .unwrap();
        let Step::Done { outcome, returns } = done else {
            panic!("taking down the only bet settles at once");
        };
        assert_eq!(returns, vec![stake]);
        assert_eq!(*outcome.last().unwrap(), SETTLE);
        assert_eq!(
            g.settle(&bets, &outcome),
            Some(vec![stake]),
            "the record replays"
        );
    }
}

/// Finding 1 beside working bets: the timeout takes the waiting Come down even when a Pass Line
/// is up, and the round then waits for the player's roll with no deadline at all.
#[test]
fn a_waiting_come_comes_down_beside_a_working_pass_line() {
    let g = mine_house::games::game(CRAPS).unwrap();
    let bets = [
        Bet {
            kind: k::PASS,
            amount: MINE / 10,
        },
        Bet {
            kind: k::COME,
            amount: 600 * MINE,
        },
    ];
    // A come-out that sets a point: the Pass Line travels, the Come still waits.
    let (shown, s) = (0u64..)
        .find_map(|s| match g.open(&bets, &mut Draws::new(seed(s), 3, 0)) {
            Some(Step::Open { shown, .. })
                if craps::replay(&bets, &shown).unwrap().puck.is_some() =>
            {
                Some((shown, s))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(g.wait_ms(&bets, &shown), IDLE_MS);
    assert_eq!(g.timeout(&bets, &shown), Timeout::Choose(IDLE));
    let Some(Step::Open { shown, charges }) =
        g.act(&bets, 0, &shown, IDLE, &mut Draws::new(seed(s), 3, 1))
    else {
        panic!("the Pass Line is still up");
    };
    assert!(charges.is_empty(), "a take-down is charged nothing");
    let t = craps::replay(&bets, &shown).unwrap();
    assert_eq!(t.lamps[0].fate, Fate::Up);
    assert_eq!((t.lamps[1].fate, t.lamps[1].back), (Fate::Down, 600 * MINE));
    // Nothing waits now: no deadline, and the timeout rule is to wait.
    assert_eq!(g.wait_ms(&bets, &shown), 0);
    assert_eq!(g.timeout(&bets, &shown), Timeout::Wait);
    assert_eq!(g.raise(&bets, 0, &shown, IDLE), Err("house/not-now"));
    // The player may still take a waiting bet down by hand before the timeout, as before.
    let fresh = craps::replay(&bets, &shown[..1]).unwrap();
    assert_eq!(fresh.allows(TAKE + 1), Ok(0));
}

/// The strike is its own draw: drawn from the round's seed under its own step, the same for any
/// book, at its stated chance and weights over many seeds.
#[test]
fn the_strike_is_drawn_apart_from_the_outcome_at_its_stated_chances() {
    let n = 200_000u64;
    let mut struck = [0u64; 2];
    let mut by = [
        std::collections::BTreeMap::<u32, u64>::new(),
        Default::default(),
    ];
    for s in 0..n {
        let strikes = draw::strikes(&seed(s), s, &TEMPERS);
        assert_eq!(strikes.len(), 2);
        for (t, m) in strikes.iter().enumerate() {
            if *m > 1 {
                struck[t] += 1;
                *by[t].entry(*m).or_default() += 1;
            }
        }
        // The outcome's draw is step 0's, untouched by the strike's.
        if s < 100 {
            let d = Bolt.draw(&mut Draws::new(seed(s), s, 0));
            assert_eq!(d, vec![draw::int(&seed(s), s, 0, 0, 10) as u8]);
        }
    }
    // Within five standard deviations of 2/25 and 1/50.
    let near = |got: u64, p: f64| {
        let mean = p * n as f64;
        let sd = (mean * (1.0 - p)).sqrt();
        (got as f64 - mean).abs() < 5.0 * sd
    };
    assert!(near(struck[0], 0.08), "{struck:?}");
    assert!(near(struck[1], 0.02), "{struck:?}");
    for (t, table) in TEMPERS.iter().enumerate() {
        for (m, w) in table.multiples {
            let p = f64::from(*w) / table.weight() as f64;
            assert!(near(by[t][m], p * struck[t] as f64 / n as f64), "{t} x{m}");
        }
    }
}

/// The quote reserves the struck worst case: the best outcome with every table at its largest
/// multiple. A struck bet's top return is held to 1,000 after the multiple, and a bet is a long
/// shot by its struck top.
#[test]
fn the_quote_reserves_the_struck_worst_case() {
    let stake = 10 * MINE;
    let one = |kind| {
        [Bet {
            kind,
            amount: stake,
        }]
    };
    let quote = |b: &[Bet]| round::quote_by(&Bolt, b).unwrap();
    // CALM: x1.96, as with no lightning.
    let q0 = quote(&one(LOW_CALM));
    assert_eq!(q0.max_profit, stake * 96 / 100);
    assert!(!q0.long);
    // STRUCK: x1.71 at x5.
    let q1 = quote(&one(LOW_STRUCK));
    assert_eq!(q1.max_profit, stake * 171 / 100 * 5 - stake);
    assert!(!q1.long);
    // STORM's NINE: x8 at x50, x400, a long shot.
    let q3 = quote(&one(NINE_STORM));
    assert_eq!(q3.max_profit, stake * 400 - stake);
    assert!(q3.long);
    // A book of LOW and HIGH: the digits never pay both, so the worst is the larger side struck.
    let both = [
        Bet {
            kind: LOW_STRUCK,
            amount: stake,
        },
        Bet {
            kind: HIGH_STORM,
            amount: stake,
        },
    ];
    let q = quote(&both);
    assert_eq!(q.max_profit, stake * 164 / 100 * 50 - 2 * stake);
    // Its C is the two bets' catalogue C, credited at acceptance.
    let c = stake * 253 / 10_000 + stake * 121 / 5_000;
    assert_eq!((q.cost, q.cost_frac), (c, 0));
    // And no outcome with any strike ever returns more than the worst case reserved.
    for d in 0..10u8 {
        for (strike, _) in lightning::strikes(&Bolt) {
            let s = round::settle_struck(&Bolt, &both, &[d], &strike).unwrap();
            assert!(s.returned() <= q.stake + q.max_profit);
        }
    }
}

/// A catalogue whose struck top return passes 1,000 is refused: by the check every game of the
/// build is held to, and book by book.
#[test]
fn a_catalogue_whose_struck_top_passes_the_cap_is_refused() {
    assert_eq!(rules::lightning_ok(&Bolt), Ok(()));
    assert_eq!(rules::lightning_ok(&Overcast), Err("house/top-return"));
    let long = [Bet {
        kind: 1,
        amount: MINE,
    }];
    assert_eq!(round::quote_by(&Overcast, &long), Err("house/top-return"));
    // Its calm bet is unaffected.
    assert!(round::quote_by(
        &Overcast,
        &[Bet {
            kind: 0,
            amount: MINE
        }]
    )
    .is_ok());
    // Every game of this build passes.
    for g in mine_house::games::REGISTRY.0 {
        assert_eq!(rules::lightning_ok(*g), Ok(()), "{}", g.name());
    }
}

/// A struck round multiplies the return of every winning bet of its table, and only those: a
/// losing bet is not helped, and a calm bet beside it is untouched.
#[test]
fn a_struck_round_multiplies_every_winning_bet_of_its_table() {
    let bets = [
        Bet {
            kind: LOW_CALM,
            amount: MINE,
        },
        Bet {
            kind: LOW_STRUCK,
            amount: MINE,
        },
        Bet {
            kind: HIGH_STORM,
            amount: MINE,
        },
    ];
    let s = round::settle_struck(&Bolt, &bets, &[2], &[4, 10]).unwrap();
    assert_eq!(s.returns, vec![MINE * 196 / 100, MINE * 171 / 100 * 4, 0]);
    let s = round::settle_struck(&Bolt, &bets, &[7], &[4, 10]).unwrap();
    assert_eq!(s.returns, vec![0, 0, MINE * 164 / 100 * 10]);
    let s = round::settle_struck(&Bolt, &bets, &[7], &[1, 1]).unwrap();
    assert_eq!(s.returns, vec![0, 0, MINE * 164 / 100]);
    // A whole round as the chain plays it: the strikes drawn from the seed, then applied.
    for n in 0..2_000u64 {
        let (settled, strikes) = round::play_struck(&Bolt, n, &bets, &seed(n)).unwrap();
        assert_eq!(strikes, draw::strikes(&seed(n), n, &TEMPERS));
        assert_eq!(
            Some(settled.clone()),
            round::settle_struck(&Bolt, &bets, &settled.outcome, &strikes)
        );
    }
}

/// Each bet's exact C with its strike, by enumeration over all ten digits and every strike of
/// both tables through the rules module, equals the catalogue and the closed form; and a book's
/// credited C is the sum of its bets'.
#[test]
fn every_bets_c_with_its_strike_is_its_catalogue_c_exactly() {
    let law: Vec<(Vec<u8>, BigRational)> = (0..10).map(|d| (vec![d], q(1, 10))).collect();
    assert_eq!(lightning::mean(&TEMPERS[0]), q(57, 50));
    assert_eq!(lightning::mean(&TEMPERS[1]), q(119, 100));
    let m = TEMPERS[0].mean();
    assert_eq!(q(m.num, m.den), q(57, 50), "the interface's own mean");
    for e in Bolt.catalogue() {
        let bets = [Bet {
            kind: e.kind,
            amount: 100 * MINE,
        }];
        let c = lightning::per_unit(&Bolt, &bets, &law);
        assert_eq!(c, q(e.edge.num, e.edge.den), "{}", e.label);
        assert_eq!(
            lightning::expected_cost(&Bolt, &bets, &law),
            lightning::expected_cost_closed(&Bolt, &bets, &law)
        );
    }
}

/// Finding 6 in the casino layer: a round whose settlement the kernel refused after its outcome
/// was drawn settles again on that outcome in the next block, never goes back whole, even though
/// the kernel does not hold it decided.
#[test]
fn a_drawn_round_whose_settlement_was_refused_settles_again_and_is_never_returned() {
    use mine_house::state::{HouseBet, Houses};
    use mine_kernel::{Item, TableInput};
    use mine_table::{Ctx, SeedId};
    let keys = mine_kernel::ProjectKeys {
        treasury: mine_kernel::AccountId([1; 32]),
        faucet_operator: mine_kernel::AccountId([2; 32]),
        bots: Vec::new(),
        fleet: Vec::new(),
    };
    let mut kernel = mine_kernel::State::genesis(mine_kernel::Params::settled(keys, 0)).unwrap();
    let mut houses = Houses::default();
    let who = mine_kernel::AccountId([7; 32]);
    let call = HouseBet {
        hand: None,
        game: mine_house::games::ROULETTE,
        bets: vec![Bet {
            kind: 153,
            amount: MINE,
        }],
    };
    let body = houses.prepare(&who, &call).unwrap();
    let mine_kernel::TxBody::HouseBet {
        round: id,
        stake,
        most_stake,
        max_profit,
        cost,
        cost_frac,
        ..
    } = body.clone()
    else {
        panic!()
    };
    let seeds: std::collections::BTreeMap<SeedId, mine_core::Hash> =
        [(SeedId { term: 0, view: 2 }, seed(1))].into();
    let ctx = |h: u64, view: u64| Ctx {
        height: h,
        time_ms: h * 200,
        next: SeedId { term: 0, view },
        seeds: &seeds,
    };
    houses.placed(0, who, None, [0; 32], &call, &body, &ctx(1, 2));
    // The kernel accepted it.
    kernel.house_rounds.insert(
        id,
        mine_kernel::HouseRound {
            hand: None,
            account: who,
            game: call.game,
            stake,
            most_stake,
            max_profit,
            cost,
            cost_frac,
            opened_ms: 200,
            decided: false,
            shared: None,
            long: false,
            feed: 0,
        },
    );
    houses.after(&kernel, &Default::default(), &[], 1, 200);
    // Its seed arrives: it is drawn and settled; the kernel refuses the settlement.
    let mut items = Vec::new();
    houses.begin(&kernel, &ctx(2, 3), &mut items);
    let at = items
        .iter()
        .position(
            |i| matches!(i, Item::Table(TableInput::HouseSettle { round, .. }) if *round == id),
        )
        .expect("settled");
    houses.after(&kernel, &[at].into(), &[], 2, 400);
    // The next block settles it again, on the same outcome; it never sends it back.
    for h in 3..6 {
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx(h, h + 1), &mut items);
        assert!(
            !items
                .iter()
                .any(|i| matches!(i, Item::Table(TableInput::HouseReturn { .. }))),
            "a drawn round is never returned whole"
        );
        let at = items
            .iter()
            .position(
                |i| matches!(i, Item::Table(TableInput::HouseSettle { round, .. }) if *round == id),
            )
            .expect("settled again");
        houses.after(&kernel, &[at].into(), &[], h, h * 200);
    }
}
