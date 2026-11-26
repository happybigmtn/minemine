//! House seats at every public table (GDD section 7; decisions 62 and 64).
//!
//! Every staked public table keeps at least its game's minimum of house seats, so that no one
//! owner or team can hold more than the free seats: four of eight at Roulette with lanterns. The
//! chain buys them in itself from the bot pool, through the kernel, at the lowest tier and at the
//! batched tiers alike. A game with no minimum keeps none.
mod common;
use common::*;
use mine_kernel::{AccountId, GameId, Payee, RuleAccount, MINE};
use mine_table::games::testgame::BREAKS;
use mine_table::games::{SKILL_CRAPS, SKILL_DRAGON_TIGER, SKILL_ROULETTE, SKILL_THE_WELL};
use mine_table::Event;

fn with_house(users: u32) -> Sim {
    Sim::new(users, |r| {
        r.house_seats = true;
        r.house_floor = true;
    })
}

fn is_bot(sim: &Sim, key: &AccountId) -> bool {
    sim.kernel.params.keys.bots.contains(key)
}

fn house_held(sim: &Sim) -> usize {
    sim.kernel
        .holds
        .values()
        .filter(|h| h.payee == Payee::Bots)
        .count()
}

/// The seats of each table an event list seats, as (game, people, house seats).
fn tables(sim: &Sim, events: &[Event]) -> Vec<(GameId, usize, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Seated { game, seats, .. } => {
                let house = seats.iter().filter(|k| is_bot(sim, k)).count();
                Some((*game, seats.len() - house, house))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_lowest_tier_table_of_ordinary_mine_keeps_four_house_seats_at_roulette() {
    let mut sim = with_house(8);
    // Three people are one short of the four free seats: nobody is seated, nothing is bought.
    let sends = (0..3).map(|i| sim.enter(user(i), 0)).collect();
    sim.block(200, sends);
    let events = sim.run(1_000);
    assert!(tables(&sim, &events).is_empty());
    assert_eq!(house_held(&sim), 0);
    // The fourth fills the free seats. The block after, the chain has bought in four house
    // seats from the bot pool; the block after that, the table starts.
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    let send = sim.enter(user(3), 0);
    sim.block(200, vec![send]);
    sim.block(200, Vec::new());
    assert_eq!(house_held(&sim), 4);
    assert_eq!(sim.kernel.rule_balance(RuleAccount::Bots), pool - 4 * MINE);
    let events = sim.block(200, Vec::new());
    assert_eq!(tables(&sim, &events), [(SKILL_ROULETTE, 4, 4)]);
    // The heat is played to its end; the house seats move at each close and the bot pool is
    // paid what they won, through the kernel.
    let table = seated(&events)[0].0;
    let house: Vec<bool> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.house)
        .collect();
    // The people seal nothing: each keeps its lanterns and takes nothing that spin.
    let all = sim.play_out(table, |_, _| None, |_, seat| !house[seat]);
    let (_, _, split) = settled(&all, table).expect("the heat settled");
    let won: u128 = split
        .iter()
        .zip(&house)
        .filter(|(_, h)| **h)
        .map(|(p, _)| *p)
        .sum();
    assert_eq!(
        sim.kernel.rule_balance(RuleAccount::Bots),
        pool - 4 * MINE + won
    );
    assert_eq!(sim.tables.stats.missed, 0);
    assert!(sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty());
}

#[test]
fn a_game_with_no_minimum_seats_eight_people() {
    let mut sim = with_house(8);
    let sends = (0..8).map(|i| sim.enter_game(user(i), 0, BREAKS)).collect();
    sim.block(200, sends);
    let events = sim.run(600);
    assert_eq!(tables(&sim, &events), [(BREAKS, 8, 0)]);
    assert_eq!(house_held(&sim), 0);
}

#[test]
fn a_batched_tiers_table_keeps_the_minimum_and_its_house_seats_have_no_rating() {
    let mut sim = with_house(8);
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    // Eight people at the tier of 10 MINE: on the tick they are two tables of four, each
    // beside four house seats bought in at ten MINE a seat.
    let sends = (0..8).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    assert_eq!(house_held(&sim), 0, "nothing is bought before the tick");
    let events = sim.run(61_000);
    assert_eq!(
        tables(&sim, &events),
        [(SKILL_ROULETTE, 4, 4), (SKILL_ROULETTE, 4, 4)]
    );
    assert_eq!(
        sim.kernel.rule_balance(RuleAccount::Bots),
        pool - 8 * 10 * MINE
    );
    assert_eq!(house_held(&sim), 0, "every house seat is at a table");
    assert!(sim.kernel.tables.values().all(|t| t.pool == 80 * MINE));
    // One of the two is played out.
    let table = seated(&events)[0].0;
    let seats = sim.tables.table(table).unwrap().seats.clone();
    let all = sim.play_out(table, |_, _| None, |_, seat| !seats[seat].house);
    let (_, _, split) = settled(&all, table).expect("the heat settled");
    assert_eq!(split.iter().sum::<u128>(), 80 * MINE * 98 / 100);
    // People are rated by what the heat paid them; a house seat is never banded and has none.
    for (seat, paid) in seats.iter().zip(&split) {
        let rating = sim.tables.rating(&seat.key) as i128;
        if seat.house {
            assert_eq!(rating, 0);
            assert!(sim
                .tables
                .leaf(&[&b"r"[..], &seat.key.0].concat())
                .is_none());
        } else {
            assert_eq!(rating, (*paid as i128 - 10 * MINE as i128) / MINE as i128);
        }
    }
}

#[test]
fn a_tick_the_bot_pool_cannot_give_house_seats_seats_nobody_and_the_buy_ins_go_back() {
    // GDD 9.3 leaves open whether a public table may run without its house seats when the
    // pool is low. It may not: the minimum is what keeps a team from holding the table.
    let mut sim = with_house(4);
    sim.kernel.params.bots_daily_budget = 0;
    let held: Vec<u128> = (0..4).map(|i| sim.mine_of(&user(i))).collect();
    let sends = (0..4).map(|i| sim.enter(user(i), 1)).collect();
    sim.block(200, sends);
    let events = sim.run(4 * 60_000);
    assert!(tables(&sim, &events).is_empty());
    let released = events
        .iter()
        .filter(|e| matches!(e, Event::Released { .. }))
        .count();
    assert_eq!(released, 4, "after three ticks without a seat");
    assert!(sim.kernel.holds.is_empty());
    for i in 0..4 {
        assert_eq!(sim.mine_of(&user(i)), held[i as usize]);
    }
}

#[test]
fn a_newcomers_waiting_table_still_starts_at_once_with_seven_house_seats() {
    let mut sim = with_house(1);
    let newcomer = id(5_000);
    let grant = mine_kernel::TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let send = sim.enter(newcomer, 0);
    sim.block(200, vec![send]);
    let events = sim.run(400);
    assert_eq!(tables(&sim, &events), [(SKILL_ROULETTE, 1, 7)]);
}

/// The house seats' chips in a heat's events, as (seat, spot), in order.
fn house_chips(events: &[Event], house: &[bool]) -> Vec<(usize, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Heat { what, .. }
                if what.get("t").and_then(|t| t.as_str()) == Some("action") =>
            {
                let seat = what.get("seat").and_then(|s| s.as_int())? as usize;
                let spot = what.get("action")?.get("type")?.as_str()?.to_string();
                house[seat].then_some((seat, spot))
            }
            _ => None,
        })
        .collect()
}

/// The seats a split pays, and the seats of the best `places` places as the adjusted scores rank
/// them: the two must be the same, so the table paid the game's own number of places.
fn assert_pays_places(scores: &[i64], penalties: &[i64], split: &[u128], places: usize) {
    let adjusted: Vec<i64> = scores.iter().zip(penalties).map(|(s, p)| s - p).collect();
    let mut want = Vec::new();
    let mut place = 0;
    for group in mine_core::rank(&adjusted).places {
        if place < places {
            want.extend(group.iter().copied());
        }
        place += group.len();
    }
    want.sort_unstable();
    let paid: Vec<usize> = (0..split.len()).filter(|&s| split[s] > 0).collect();
    assert_eq!(paid, want, "{adjusted:?} {split:?}");
}

#[test]
fn a_lowest_tier_craps_table_keeps_three_house_seats() {
    let mut sim = with_house(8);
    // Four people are one short of the five free seats; the fifth fills them, and the chain
    // buys in Craps's minimum of three (GDD section 7).
    let sends = (0..4)
        .map(|i| sim.enter_game(user(i), 0, SKILL_CRAPS))
        .collect();
    sim.block(200, sends);
    let events = sim.run(1_000);
    assert!(tables(&sim, &events).is_empty());
    assert_eq!(house_held(&sim), 0);
    sim.block(200, vec![sim.enter_game(user(4), 0, SKILL_CRAPS)]);
    let events = sim.run(600);
    assert_eq!(tables(&sim, &events), [(SKILL_CRAPS, 5, 3)]);
}

#[test]
fn a_lone_newcomers_craps_table_is_seated_at_once_and_plays_to_settlement_with_house_seats() {
    let mut sim = with_house(1);
    let newcomer = id(5_000);
    let grant = mine_kernel::TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    sim.block(200, vec![sim.enter_game(newcomer, 0, SKILL_CRAPS)]);
    let events = sim.run(400);
    assert_eq!(tables(&sim, &events), [(SKILL_CRAPS, 1, 7)]);
    let table = seated(&events)[0].0;
    let house: Vec<bool> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.house)
        .collect();
    // The newcomer chooses nothing and sits every round out.
    let all = sim.play_out(table, |_, _| None, |_, seat| !house[seat]);
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    // Craps pays two places from four seats (its module's `paid`), not the three a table of
    // eight would by default.
    assert_pays_places(&scores, &penalties, &split, 2);
    // Every house seat chose in every one of the eight rounds, at the close (a choice backed by
    // sparks is its action again, once for each).
    let chips = house_chips(&all, &house);
    for seat in (0..8).filter(|&s| house[s]) {
        assert!(
            chips.iter().filter(|(s, _)| *s == seat).count() >= 8,
            "{chips:?}"
        );
    }
    assert_eq!(sim.tables.stats.missed, 0);
    assert!(scores.iter().any(|&s| s > 0));
    // The bot pool paid seven buy-ins and was paid what its seats won, through the kernel.
    let won: u128 = split
        .iter()
        .zip(&house)
        .filter(|(_, h)| **h)
        .map(|(p, _)| *p)
        .sum();
    assert_eq!(
        sim.kernel.rule_balance(RuleAccount::Bots),
        pool - 7 * MINE + won
    );
    assert!(sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty());
}

#[test]
fn a_lowest_tier_dragon_tiger_table_keeps_four_house_seats() {
    let mut sim = with_house(8);
    let sends = (0..3)
        .map(|i| sim.enter_game(user(i), 0, SKILL_DRAGON_TIGER))
        .collect();
    sim.block(200, sends);
    let events = sim.run(1_000);
    assert!(tables(&sim, &events).is_empty());
    sim.block(200, vec![sim.enter_game(user(3), 0, SKILL_DRAGON_TIGER)]);
    let events = sim.run(600);
    assert_eq!(tables(&sim, &events), [(SKILL_DRAGON_TIGER, 4, 4)]);
}

#[test]
fn a_lone_newcomers_well_table_is_seated_at_once_and_plays_to_settlement() {
    let mut sim = with_house(1);
    let newcomer = id(5_000);
    let grant = mine_kernel::TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let pool = sim.kernel.rule_balance(RuleAccount::Bots);
    sim.block(200, vec![sim.enter_game(newcomer, 0, SKILL_THE_WELL)]);
    let events = sim.run(400);
    assert_eq!(tables(&sim, &events), [(SKILL_THE_WELL, 1, 5)]);
    let table = seated(&events)[0].0;
    let house: Vec<bool> = sim
        .tables
        .table(table)
        .unwrap()
        .seats
        .iter()
        .map(|s| s.house)
        .collect();
    // The newcomer chooses nothing (its asks would be sealed) and asks with its smallest bucket.
    let all = sim.play_out(table, |_, _| None, |_, seat| !house[seat]);
    let (scores, penalties, split) = settled(&all, table).expect("the heat settled");
    // The Well pays two places from four seats (its module's `paid`).
    assert_pays_places(&scores, &penalties, &split, 2);
    // Every house seat asked in every one of the six rounds, when the seals were opened.
    let asks = house_chips(&all, &house);
    for seat in (0..6).filter(|&s| house[s]) {
        assert!(
            asks.iter().filter(|(s, _)| *s == seat).count() >= 6,
            "{asks:?}"
        );
    }
    assert!(asks.iter().all(|(_, p)| p.starts_with('a')), "{asks:?}");
    assert_eq!(sim.tables.stats.missed, 0);
    let won: u128 = split
        .iter()
        .zip(&house)
        .filter(|(_, h)| **h)
        .map(|(p, _)| *p)
        .sum();
    assert_eq!(
        sim.kernel.rule_balance(RuleAccount::Bots),
        pool - 5 * MINE + won
    );
    assert!(sim.kernel.holds.is_empty() && sim.kernel.tables.is_empty());
}
