//! Vane's tempers through the node (`docs/build/par/vane.md`, "The tempers" and "The spread";
//! MECHANICS 3.9): whole rounds on the test network of books of CALM, STRUCK and STORM sides and
//! of the spread, and the rare outcomes forced by seed search.
//!
//! - **Whole rounds**: each book settles from the next view's seed; its record's `strike` is the
//!   two tables' strikes anyone works out from that seed (`draw::strikes`), its returns are
//!   `round::settle_struck`'s on the record's mark, the balance moves by the net, EDGE is the
//!   book's C, and the kernel reserves the struck worst case.
//! - **Seed search**: the test network's seeds are its stand-in signatures, known for every view
//!   ahead (`Sim::seed`), and a book's round number is the kernel's next. So the test works out,
//!   for each view a block could land at, the strikes and the mark a book would draw there, and
//!   lands the book at the first view that gives the outcome it wants: a STRUCK win at ×5, a STORM
//!   win at ×50 at the 50 line, and the longest STORM line (5 marks) won at ×50, ×823.50 of its
//!   stake.

use commonware_codec::Encode;
use commonware_cryptography::{ed25519, Signer as _};
use mine_core::{keccak256, Hash};
use mine_house::games::vane::{self, Side, Temper, SPREAD, TEMPERS};
use mine_house::games::VANE;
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
        game: VANE,
        bets: bets.to_vec(),
        hand: None,
    })
}

fn bet(temper: Temper, side: Side, amount: u128) -> Bet {
    Bet {
        kind: vane::kind_of(temper, side),
        amount,
    }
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

/// Lands a book in the next block, `views` views on, and plays its round out: the record, the
/// seed it drew from, and the account's MINE before.
fn play(
    sim: &mut Sim,
    key: &ed25519::PrivateKey,
    bets: &[Bet],
    views: u64,
) -> (mine_house::Record, Hash, u128, u64) {
    let who = account(key);
    let before = sim.chain.kernel.accounts[&who].mine;
    let id = sim.chain.kernel.house.next_round;
    let txs = sim.sign(vec![(key, book(bets))]);
    let out = sim.try_block(200, views, txs).expect("the block is valid");
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let target = match sim.chain.houses.round(id).expect("the round").stage {
        Stage::Seed { target } => target,
        s => panic!("{s:?}"),
    };
    // The struck worst case is what the kernel reserves.
    let quote = round::quote(VANE, bets).unwrap();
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
    let seed = sim.chain.seeds[&target];
    (record, seed, before, id)
}

/// Every check a settled record must pass: its strike from the seed, its returns by the rule, the
/// balance by the net, EDGE the book's C.
fn check(
    sim: &Sim,
    key: &ed25519::PrivateKey,
    bets: &[Bet],
    played: &(mine_house::Record, Hash, u128, u64),
) {
    let (record, seed, before, id) = played;
    let who = account(key);
    assert_eq!(record.game, VANE);
    let [r] = record.outcome[..] else {
        panic!("one mark");
    };
    assert!(r < 100);
    let tempered = bets
        .iter()
        .any(|b| vane::bet_of(b.kind).unwrap().0 != Temper::Calm);
    let strikes = if tempered {
        mine_house::draw::strikes(seed, *id, &TEMPERS)
    } else {
        Vec::new()
    };
    assert_eq!(
        record.strike, strikes,
        "the strike anyone works out from the seed"
    );
    let game = mine_house::games::game(VANE).unwrap();
    let settled = round::settle_struck(game, bets, &record.outcome, &strikes).unwrap();
    assert_eq!(record.returns, settled.returns);
    // And by hand: each side's pay on its mark, times its own table's multiple.
    for (b, got) in bets.iter().zip(&record.returns) {
        let (temper, side) = vane::bet_of(b.kind).unwrap();
        let m = temper.table().map_or(1, |t| u128::from(strikes[t]));
        let want = if side.wins(r) {
            b.amount * vane::pay(temper, side.marks()) / 100 * m
        } else {
            0
        };
        assert_eq!(*got, want, "{side:?} {temper:?} at {r}");
    }
    let staked: u128 = bets.iter().map(|b| b.amount).sum();
    let returned: u128 = record.returns.iter().sum();
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - staked + returned
    );
    let quote = round::quote(VANE, bets).unwrap();
    let cap = mine_kernel::num::part(staked, 99);
    assert_eq!(record.edge, quote.cost.min(cap));
}

#[test]
fn books_of_the_three_tempers_and_the_spread_play_whole_rounds_by_the_rule() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let spreader = sim.local.player_key(1);
    // CALM UNDER 50, STRUCK OVER 49, STORM UNDER 50 and STORM OVER 74, 1 MINE each.
    let list = [
        bet(Temper::Calm, Side::Under(50), MINE),
        bet(Temper::Struck, Side::Over(49), MINE),
        bet(Temper::Storm, Side::Under(50), MINE),
        bet(Temper::Storm, Side::Over(74), MINE),
    ];
    let q = round::quote(VANE, &list).unwrap();
    assert_eq!(
        q.cost,
        MINE / 50 + MINE * 253 / 10_000 + MINE * 121 / 5_000 + MINE * 849 / 40_000
    );
    // Marks 75 to 99: ×1.71 x 5, and ×3.29 x 50; marks 0 to 49 return less (×1.96, ×1.64 x 50).
    assert_eq!(
        q.max_profit,
        MINE * 171 / 100 * 5 + MINE * 329 / 100 * 50 - 4 * MINE
    );
    let spread = vane::spread(3 * MINE).unwrap();
    let (mut marks, mut struck, mut spread_runs) = (
        std::collections::BTreeSet::new(),
        0,
        std::collections::BTreeSet::new(),
    );
    for _ in 0..24 {
        let played = play(&mut sim, &player, &list, 1);
        check(&sim, &player, &list, &played);
        marks.insert(played.0.outcome[0]);
        struck += usize::from(played.0.strike.iter().any(|m| *m > 1));
        let played = play(&mut sim, &spreader, &spread, 1);
        check(&sim, &spreader, &spread, &played);
        assert!(
            played.0.strike.is_empty(),
            "a book of CALM rings draws no strike"
        );
        let back: u128 = played.0.returns.iter().sum();
        spread_runs.insert(back);
        assert_eq!(
            played.0.edge,
            (3 * MINE * 13 / 600).min(mine_kernel::num::part(3 * MINE, 99))
        );
    }
    assert!(marks.len() > 10, "the vane rests on many marks: {marks:?}");
    assert!(
        spread_runs.len() >= 3,
        "the spread returns by run: {spread_runs:?}"
    );
    let _ = struck;
    assert_eq!(SPREAD, [124, 149, 174]);
}

/// Searches the views ahead for the first at which `bets` would draw an outcome `want` accepts,
/// stepping on by empty blocks of `HOP` views when none of the next `HOP` does. Returns how many
/// views on the book's block must land.
fn search(sim: &mut Sim, bets: &[Bet], want: impl Fn(u8, &[u32]) -> bool) -> u64 {
    const HOP: u64 = 400;
    let game = mine_house::games::game(VANE).unwrap();
    for _ in 0..200 {
        let id = sim.chain.kernel.house.next_round;
        for views in 1..=HOP {
            let seed = seed_of(sim, after(sim, views));
            let (settled, strikes) = round::play_struck(game, id, bets, &seed).unwrap();
            if want(settled.outcome[0], &strikes) {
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
    panic!("no view gave the outcome");
}

#[test]
fn the_rare_outcomes_forced_by_seed_search_pay_their_multiples() {
    let mut sim = sim();
    let key = sim.local.player_key(3);

    // A STRUCK win at ×5, at the 50 line: ×1.71 x 5 = ×8.55.
    let list = [bet(Temper::Struck, Side::Under(50), MINE)];
    let views = search(&mut sim, &list, |r, s| r < 50 && s[0] == 5);
    let played = play(&mut sim, &key, &list, views);
    check(&sim, &key, &list, &played);
    assert_eq!(played.0.strike[0], 5);
    assert_eq!(played.0.returns, vec![MINE * 855 / 100]);

    // A STRUCK bet that loses in a struck round is not helped; STORM strikes beside it and the
    // record says so, though the book holds no STORM bet.
    let views = search(&mut sim, &list, |r, s| r >= 50 && s[0] > 1 && s[1] > 1);
    let played = play(&mut sim, &key, &list, views);
    check(&sim, &key, &list, &played);
    assert!(played.0.strike.iter().all(|m| *m > 1));
    assert_eq!(played.0.returns, vec![0]);

    // A STORM win at ×50 at the 50 line: ×1.64 x 50 = ×82, one round in 2,000.
    let list = [
        bet(Temper::Storm, Side::Over(49), MINE),
        bet(Temper::Calm, Side::Under(50), MINE),
    ];
    let views = search(&mut sim, &list, |r, s| r > 49 && s[1] == 50);
    let played = play(&mut sim, &key, &list, views);
    check(&sim, &key, &list, &played);
    assert_eq!(played.0.returns, vec![82 * MINE, 0]);

    // The longest STORM line, 5 marks, won at ×50: ×16.47 x 50 = ×823.50, the most any Vane bet
    // returns, one round in 20,000. A long shot, inside the cap.
    let list = [bet(Temper::Storm, Side::Under(5), MINE / 10)];
    let q = round::quote(VANE, &list).unwrap();
    assert!(q.long);
    assert_eq!(q.max_profit, MINE / 10 * 1_647 / 100 * 50 - MINE / 10);
    let views = search(&mut sim, &list, |r, s| r < 5 && s[1] == 50);
    let played = play(&mut sim, &key, &list, views);
    check(&sim, &key, &list, &played);
    assert_eq!(played.0.returns, vec![MINE / 10 * 82_350 / 100]);
    assert_eq!(
        played.0.returns[0],
        q.stake + q.max_profit,
        "the whole reserve, paid"
    );
}
