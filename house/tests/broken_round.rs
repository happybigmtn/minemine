//! The wide review's M3 (`docs/build/reviews/wide-review.md`): a `Broken` round whose kernel book
//! is gone is forgotten in the next block's first step — off the round map, its leaf deleted, one
//! `Returned` said — and is never marked again. It is not kept and rewritten every block.

use std::collections::BTreeMap;

use mine_house::state::{round_key, HouseBet, HouseEvent, Houses, Stage};
use mine_house::Bet;
use mine_kernel::{Item, TableInput, MINE};
use mine_table::{Ctx, SeedId};

fn seed(n: u64) -> mine_core::Hash {
    mine_core::keccak256(&n.to_be_bytes())
}

fn returned(houses: &Houses, id: u64) -> usize {
    houses
        .events
        .iter()
        .filter(|e| matches!(e, HouseEvent::Returned { round } if *round == id))
        .count()
}

fn mentions(items: &[Item], id: u64) -> bool {
    items.iter().any(|i| {
        matches!(i,
            Item::Table(
                TableInput::HouseSettle { round, .. }
                | TableInput::HouseStep { round, .. }
                | TableInput::HouseReturn { round },
            ) if *round == id
        )
    })
}

#[test]
fn a_broken_round_with_no_kernel_book_is_forgotten_once_and_never_rewritten() {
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
    let seeds: BTreeMap<SeedId, mine_core::Hash> = [(SeedId { term: 0, view: 2 }, seed(1))].into();
    let ctx = |h: u64| Ctx {
        height: h,
        time_ms: h * 200,
        next: SeedId {
            term: 0,
            view: h + 1,
        },
        seeds: &seeds,
    };
    houses.placed(0, who, None, [0; 32], &call, &body, &ctx(1));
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
    houses.begin(&kernel, &ctx(2), &mut items);
    let at = items
        .iter()
        .position(
            |i| matches!(i, Item::Table(TableInput::HouseSettle { round, .. }) if *round == id),
        )
        .expect("settled");
    houses.after(&kernel, &[at].into(), &[], 2, 400);
    assert_eq!(houses.round(id).map(|r| r.stage), Some(Stage::Broken));
    assert!(houses.leaf(&round_key(id)).is_some());
    houses.take_dirty();

    // The kernel no longer holds its book.
    kernel.house_rounds.remove(&id);

    // One block: it is forgotten.
    let mut items = Vec::new();
    houses.begin(&kernel, &ctx(3), &mut items);
    assert!(
        !mentions(&items, id),
        "nothing is sent for a book the kernel does not hold"
    );
    houses.after(&kernel, &Default::default(), &[], 3, 600);
    assert!(houses.round(id).is_none(), "gone from the round map");
    assert!(houses.rounds().all(|r| r.id != id));
    assert!(houses.leaf(&round_key(id)).is_none(), "its leaf is deleted");
    assert!(!houses.leaf_keys().contains(&round_key(id)));
    assert!(
        houses.take_dirty().contains(&round_key(id)),
        "marked once, so the tree deletes the leaf"
    );
    assert_eq!(returned(&houses, id), 1, "said once");

    // The blocks after: never marked, never said again.
    for h in 4..7 {
        let mut items = Vec::new();
        houses.begin(&kernel, &ctx(h), &mut items);
        assert!(!mentions(&items, id));
        houses.after(&kernel, &Default::default(), &[], h, h * 200);
        assert!(
            !houses.take_dirty().contains(&round_key(id)),
            "not re-marked"
        );
        assert_eq!(returned(&houses, id), 0);
        assert!(houses.leaf(&round_key(id)).is_none());
    }
}

/// D-504 P0 (`chain/house/src/state.rs:1225`): a `Broken` round that fed a jackpot pool must NOT
/// draw its jackpot from a past seed via `ctx.seeds.last_key_value()`. It must commit to a future
/// target `SeedId` (`ctx.next`) and draw only once that future seed arrives.
#[test]
fn a_broken_jackpot_round_waits_for_a_future_seed_instead_of_reading_a_past_seed() {
    use mine_house::draw::Draws;
    use mine_house::state::JACKPOT_STEP;
    use mine_kernel::{jackpot, JackpotPool, PoolEnd, PoolTerms};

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
        panic!("expected HouseBet body");
    };

    let feed = MINE / 10;
    let terms = PoolTerms {
        feed_bps: 100,
        reserve_bps: 1_000,
        ceiling: 100 * MINE,
        start: 10 * MINE,
        end: PoolEnd::Draw,
    };
    let pool = JackpotPool {
        terms,
        balance: 10 * MINE,
        reserve: 0,
        fed: 10 * MINE,
        rolled_in: 0,
        won: 0,
        ended: 0,
        wins: 0,
        last: Vec::new(),
    };
    kernel.house_pools.insert(call.game, pool.clone());

    let past_seed_id = SeedId { term: 0, view: 2 };
    let past_seed = seed(101);
    let mut seeds: BTreeMap<SeedId, mine_core::Hash> = [(past_seed_id, past_seed)].into();

    houses.placed(
        0,
        who,
        None,
        [0; 32],
        &call,
        &body,
        &Ctx {
            height: 1,
            time_ms: 200,
            next: past_seed_id,
            seeds: &seeds,
        },
    );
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
            decided: true,
            shared: None,
            long: false,
            feed,
        },
    );
    houses.after(&kernel, &Default::default(), &[], 1, 200);

    // Block 2: initial settlement is attempted on past_seed_id and refused by the kernel.
    let mut items = Vec::new();
    houses.begin(
        &kernel,
        &Ctx {
            height: 2,
            time_ms: 400,
            next: SeedId { term: 0, view: 3 },
            seeds: &seeds,
        },
        &mut items,
    );
    let settle_idx = items
        .iter()
        .position(
            |i| matches!(i, Item::Table(TableInput::HouseSettle { round, .. }) if *round == id),
        )
        .expect("initial HouseSettle emitted");
    houses.after(&kernel, &[settle_idx].into(), &[], 2, 400);
    assert_eq!(houses.round(id).map(|r| r.stage), Some(Stage::Broken));

    // Block 3: only past_seed_id is in `seeds`; `ctx.next` is future target view 4.
    // The broken jackpot round must NOT settle on `past_seed_id`; it must wait for `target = view 4`.
    let future_target = SeedId { term: 0, view: 4 };
    let mut items = Vec::new();
    houses.begin(
        &kernel,
        &Ctx {
            height: 3,
            time_ms: 600,
            next: future_target,
            seeds: &seeds,
        },
        &mut items,
    );
    assert!(
        !mentions(&items, id),
        "broken jackpot round must not settle using a past seed from ctx.seeds"
    );
    assert_eq!(
        houses.round(id).map(|r| r.stage),
        Some(Stage::Seed {
            target: future_target
        })
    );
    houses.after(&kernel, &Default::default(), &[], 3, 600);

    // Block 4 (before future_target arrives): still waiting.
    let mut items = Vec::new();
    houses.begin(
        &kernel,
        &Ctx {
            height: 4,
            time_ms: 800,
            next: SeedId { term: 0, view: 5 },
            seeds: &seeds,
        },
        &mut items,
    );
    assert!(
        !mentions(&items, id),
        "still waiting until target seed arrives"
    );
    houses.after(&kernel, &Default::default(), &[], 4, 800);

    // Block 5: future_target arrives with a seed whose jackpot draw differs from past_seed.
    let (delta, _) = jackpot::parts(&pool.terms, feed);
    let range = jackpot::draw_range(&pool, delta).expect("nonzero jackpot draw range");
    let past_draw = Draws::new(past_seed, id, JACKPOT_STEP).int(range);
    let future_seed = (200u64..)
        .map(seed)
        .find(|s| Draws::new(*s, id, JACKPOT_STEP).int(range) != past_draw)
        .expect("find future seed with distinct jackpot draw");
    let expected_draw = Draws::new(future_seed, id, JACKPOT_STEP).int(range);
    seeds.insert(future_target, future_seed);

    let mut items = Vec::new();
    houses.begin(
        &kernel,
        &Ctx {
            height: 5,
            time_ms: 1_000,
            next: SeedId { term: 0, view: 6 },
            seeds: &seeds,
        },
        &mut items,
    );
    let emitted = items
        .iter()
        .find_map(|i| match i {
            Item::Table(TableInput::HouseSettle {
                round,
                jackpot: Some(j),
                ..
            }) if *round == id => Some(*j),
            _ => None,
        })
        .expect("HouseSettle with jackpot emitted once future seed arrived");
    assert_eq!(
        emitted.draw, expected_draw,
        "jackpot draw must come from the future target seed, not the past seed"
    );
    assert_ne!(emitted.draw, past_draw);
    houses.after(&kernel, &Default::default(), &[], 5, 1_000);
    assert!(houses.round(id).is_none(), "round settled and cleared");
}
