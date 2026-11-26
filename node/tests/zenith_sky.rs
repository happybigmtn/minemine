//! Zenith's sky bets through the node (`docs/build/par/zenith.md`, "The sky bets"; MECHANICS
//! 3.6): whole rounds on the test network of books holding OVER THE TOP and ZENITH beside the five
//! bets they leave as they were, and the rare outcomes forced by seed search.
//!
//! - **Whole rounds**: each book settles from the next view's seed; its record's twelve bytes are a
//!   hand the rule deals, its returns are the module's on that hand and, for the sky bets, by hand
//!   from the sky (`zenith::sky`), its `strike` is empty (Zenith has no lightning), the balance
//!   moves by the net, EDGE is the book's C, and the kernel reserves the quote's worst case.
//! - **Seed search**: the test network's seeds are its stand-in signatures, known for every view
//!   ahead (`Sim::seed`), and a book's round number is the kernel's next. So the test works out,
//!   for each view a block could land at, the hand a book would draw there, and lands the book at
//!   the first view that gives the hand it wants: a nine against a nine (ZENITH loses on the tie),
//!   a ZENITH won while the losing side goes over the top, OVER THE TOP made only by a third card,
//!   a hand where no side passes, and Banker's zenith beside Player's twins over the top, the
//!   most this book returns.

use commonware_codec::Encode;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{keccak256, Hash};
use mine_edge_rules::baccarat::{self, Hand, Winner};
use mine_house::games::{bc, zenith, BACCARAT};
use mine_house::{round, Bet, HouseBet, Stage};
use mine_kernel::{AccountId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};
use mine_table::SeedId;

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    let mut sim = Sim::new(Local {
        validators: 4,
        players: 4,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    });
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn book(bets: &[Bet]) -> Call {
    Call::HouseBet(HouseBet {
        game: BACCARAT,
        bets: bets.to_vec(),
        hand: None,
    })
}

fn bet(kind: u64, amount: u128) -> Bet {
    Bet { kind, amount }
}

/// The seed of a view, as the chain keeps it: the hash of its signature.
fn seed_of(sim: &Sim, id: SeedId) -> Hash {
    keccak256(&sim.seed(id).signature.encode())
}

/// The view a book in a block `views` views on waits for, unless the block ends its term.
fn after(sim: &Sim, views: u64) -> SeedId {
    SeedId {
        term: sim.chain.head.term,
        view: sim.chain.head.view + views + 1,
    }
}

type Played = (mine_house::Record, u128, u64);

/// Lands a book in the next block, `views` views on, and plays its round out: the record, the
/// account's MINE before, and the round.
fn play(sim: &mut Sim, key: &ed25519::PrivateKey, bets: &[Bet], views: u64) -> Played {
    let who = account(key);
    let before = sim.chain.kernel.accounts[&who].mine;
    let id = sim.chain.kernel.house.next_round;
    let txs = sim.sign(vec![(key, book(bets))]);
    let out = sim.try_block(200, views, txs).expect("the block is valid");
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    assert!(matches!(
        sim.chain.houses.round(id).expect("the round").stage,
        Stage::Seed { .. }
    ));
    // The quote's worst case is what the kernel reserves.
    let quote = round::quote(BACCARAT, bets).unwrap();
    assert_eq!(
        sim.chain.kernel.house_rounds[&id].max_profit,
        quote.max_profit
    );
    for _ in 0..4 {
        if sim.chain.houses.round(id).is_none() {
            break;
        }
        sim.block(200, vec![]);
    }
    assert!(sim.chain.houses.round(id).is_none(), "settled");
    let record = sim.chain.houses.settled_records(&who)[0].clone();
    assert_eq!(record.id, id);
    (record, before, id)
}

/// What a sky bet returns on a hand, worked out by hand from the sheet's rule.
fn by_hand(kind: u64, amount: u128, h: &Hand) -> u128 {
    let over =
        |cards: &[baccarat::Card]| cards.iter().map(|c| u32::from(c.value())).sum::<u32>() >= 10;
    let nine = |cards: &[baccarat::Card]| baccarat::score(&cards[..2]) == 9;
    match kind {
        bc::OVER_THE_TOP if over(&h.player) || over(&h.banker) => amount * 46 / 25,
        bc::ZENITH
            if match h.winner {
                Winner::Player => nine(&h.player),
                Winner::Banker => nine(&h.banker),
                Winner::Tie => false,
            } =>
        {
            amount * 28 / 5
        }
        bc::OVER_THE_TOP | bc::ZENITH => 0,
        _ => baccarat::settlement(zenith::target(kind).unwrap(), amount, h),
    }
}

/// Every check a settled record must pass; returns its hand.
fn check(sim: &Sim, key: &ed25519::PrivateKey, bets: &[Bet], played: &Played) -> Hand {
    let (record, before, _) = played;
    let who = account(key);
    assert_eq!(record.game, BACCARAT);
    assert_eq!(record.outcome.len(), 12);
    let h = zenith::hand_of(&record.outcome).expect("a hand the rule deals");
    assert!(record.strike.is_empty(), "Zenith has no lightning");
    let settled = round::settle(BACCARAT, bets, &record.outcome).unwrap();
    assert_eq!(record.returns, settled.returns);
    for (b, got) in bets.iter().zip(&record.returns) {
        assert_eq!(*got, by_hand(b.kind, b.amount, &h), "kind {}", b.kind);
    }
    let staked: u128 = bets.iter().map(|b| b.amount).sum();
    let returned: u128 = record.returns.iter().sum();
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - staked + returned
    );
    // EDGE is the book's exact C rounded down, or one unit more where the account's carry of the
    // remainders below 10^-18 crosses a unit (the house's `cost_of` and the kernel's carry).
    let q = round::quote(BACCARAT, bets).unwrap();
    let cap = mine_kernel::num::part(staked, 99);
    let (eff_cost, eff_frac) = if q.cost > cap || (q.cost == cap && q.cost_frac > 0) {
        (cap, 0)
    } else {
        (q.cost, q.cost_frac)
    };
    assert!(
        record.edge == eff_cost || (eff_frac > 0 && record.edge == eff_cost + 1),
        "EDGE is the book's capped C: {} against {eff_cost}",
        record.edge,
    );
    h
}

/// The sky's book: OFTEN's BANKER with OVER THE TOP, ZENITH, and a TIE.
fn sky_book() -> Vec<Bet> {
    vec![
        bet(bc::BANKER, MINE),
        bet(bc::TIE, MINE / 2),
        bet(bc::OVER_THE_TOP, MINE),
        bet(bc::ZENITH, MINE),
    ]
}

#[test]
fn books_with_the_sky_bets_play_whole_rounds_by_the_rule() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let all = sim.local.player_key(1);
    let list = sky_book();
    let q = round::quote(BACCARAT, &list).unwrap();
    // The worst is Banker's zenith with the loser over the top: 0.95 + 0.84 + 4.6, less the TIE's
    // 0.5 (a tie over the top is less: 4 + 0.84 less ZENITH's 1).
    assert_eq!(
        q.max_profit,
        MINE * 95 / 100 + MINE * 21 / 25 + MINE * 23 / 5 - MINE / 2
    );
    // All seven bets in one book, 0.1 MINE each but BANKER's 1.
    let seven: Vec<Bet> = mine_house::games::catalogue(BACCARAT)
        .iter()
        .map(|e| {
            bet(
                e.kind,
                if e.kind == bc::BANKER {
                    MINE
                } else {
                    MINE / 10
                },
            )
        })
        .collect();
    assert_eq!(seven.len(), 7);
    let (mut over, mut zen, mut winners) = (0, 0, std::collections::BTreeSet::new());
    for _ in 0..24 {
        let played = play(&mut sim, &player, &list, 1);
        let h = check(&sim, &player, &list, &played);
        let s = zenith::sky(&h);
        over += usize::from(s.over());
        zen += usize::from(s.zenith);
        winners.insert(format!("{:?}", h.winner));
        let played = play(&mut sim, &all, &seven, 1);
        check(&sim, &all, &seven, &played);
    }
    assert!(over > 4 && over < 22, "over the top on about half: {over}");
    assert!(winners.len() >= 2, "{winners:?}");
    let _ = zen;
}

/// Searches the views ahead for the first at which `bets` would draw a hand `want` accepts,
/// stepping on by empty blocks of `HOP` views when none of the next `HOP` does. Returns how many
/// views on the book's block must land.
fn search(sim: &mut Sim, bets: &[Bet], want: impl Fn(&Hand) -> bool) -> u64 {
    const HOP: u64 = 400;
    for _ in 0..200 {
        let id = sim.chain.kernel.house.next_round;
        for views in 1..=HOP {
            let seed = seed_of(sim, after(sim, views));
            let settled = round::play(BACCARAT, id, bets, &seed).unwrap();
            if want(&zenith::hand_of(&settled.outcome).unwrap()) {
                // Confirm on a block built and not adopted: the round waits on that very view.
                let key = sim.local.player_key(3);
                let txs = sim.sign(vec![(&key, book(bets))]);
                let (_, next, _) = sim.build(200, views, txs).unwrap();
                if let Some(Stage::Seed { target }) = next.houses.round(id).map(|r| r.stage) {
                    if target == after(sim, views) {
                        return views;
                    }
                }
            }
        }
        sim.try_block(200, HOP, vec![])
            .expect("an empty block, views on");
    }
    panic!("no view gave the hand");
}

#[test]
fn the_rare_hands_forced_by_seed_search_settle_the_sky_by_the_rule() {
    let mut sim = sim();
    let key = sim.local.player_key(3);
    let list = sky_book();
    let nine = |c: &[baccarat::Card]| baccarat::score(&c[..2]) == 9;

    // A nine against a nine: a tie, so ZENITH loses; BANKER pushes, TIE wins 8 to 1.
    let views = search(&mut sim, &list, |h| nine(&h.player) && nine(&h.banker));
    let played = play(&mut sim, &key, &list, views);
    let h = check(&sim, &key, &list, &played);
    assert_eq!(h.winner, Winner::Tie);
    let s = zenith::sky(&h);
    assert!(!s.zenith && !s.over(), "{s:?}");
    assert_eq!(played.0.returns, vec![MINE, MINE / 2 * 9, 0, 0]);

    // A ZENITH won while the losing side goes over the top: both sky bets win.
    let views = search(&mut sim, &list, |h| {
        let s = zenith::sky(h);
        s.zenith && s.over()
    });
    let played = play(&mut sim, &key, &list, views);
    let h = check(&sim, &key, &list, &played);
    let s = zenith::sky(&h);
    // The winner's natural nine never passes the keystone itself: it is the loser that went over.
    match h.winner {
        Winner::Player => assert!(s.player.is_none() && s.banker.is_some()),
        Winner::Banker => assert!(s.banker.is_none() && s.player.is_some()),
        Winner::Tie => panic!("a zenith is never a tie"),
    }
    assert_eq!(played.0.returns[2..], [MINE * 46 / 25, MINE * 28 / 5]);

    // OVER THE TOP made only by a third card: neither side's first two reach ten.
    let views = search(&mut sim, &list, |h| {
        let s = zenith::sky(h);
        s.over() && s.player.is_none_or(|i| i == 2) && s.banker.is_none_or(|i| i == 2)
    });
    let played = play(&mut sim, &key, &list, views);
    let h = check(&sim, &key, &list, &played);
    assert!(h.player.len() + h.banker.len() > 4, "a third card dealt");
    assert_eq!(played.0.returns[2], MINE * 46 / 25);

    // No side passes and no zenith: both sky bets lose, the mains settle as before.
    let views = search(&mut sim, &list, |h| {
        let s = zenith::sky(h);
        !s.over() && !s.zenith && h.winner != Winner::Tie
    });
    let played = play(&mut sim, &key, &list, views);
    check(&sim, &key, &list, &played);
    assert_eq!(played.0.returns[2..], [0, 0]);

    // Banker's zenith beside Player's twins over the top: ZENITH, PLAYER TWIN and OVER THE TOP all
    // win, the worst case the quote reserved for this book, paid whole.
    let list = [
        bet(bc::ZENITH, MINE),
        bet(bc::PLAYER_TWIN, MINE),
        bet(bc::OVER_THE_TOP, MINE),
    ];
    let q = round::quote(BACCARAT, &list).unwrap();
    assert_eq!(q.max_profit, MINE * 23 / 5 + 11 * MINE + MINE * 21 / 25);
    let views = search(&mut sim, &list, |h| {
        let s = zenith::sky(h);
        s.zenith && s.over() && h.player[0].rank == h.player[1].rank
    });
    let played = play(&mut sim, &key, &list, views);
    let h = check(&sim, &key, &list, &played);
    assert_eq!(h.winner, Winner::Banker);
    let returned: u128 = played.0.returns.iter().sum();
    assert_eq!(returned, q.stake + q.max_profit, "the whole reserve, paid");
}
