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
