//! A table in the middle of a heat survives a snapshot, in each game on the chain.
//!
//! A validator that restarts, or syncs from a peer, reads the table layer back from bytes
//! (`src/snapshot.rs`). The games lanes gave a table things the first byte form did not know:
//! house seats and the seed they draw from, a sealed phase's seals and what was revealed, the
//! stages that hold a phase at its close, the game a buy-in asked for. Each test here plays one
//! heat twice. The second time the table layer is thrown away after every block and read back
//! from its own bytes: the bytes of what was read are the same bytes, every leaf under the state
//! root is the same leaf, and the heat then runs to the same events and the same money.
mod common;
use common::*;
use mine_core::{keccak256, Action, Json};
use mine_kernel::{AccountId, GameId, TxBody};
use mine_table::games::testgame::BREAKS;
use mine_table::games::{SKILL_DRAGON_TIGER, SKILL_ROULETTE};
use mine_table::{seal_and_reveal, Event, PlayCall};
use std::collections::BTreeSet;

fn act(sim: &mut Sim, who: AccountId, table: u64, action: &Action) -> Send {
    sim.seq += 1;
    Send::Play(
        who,
        PlayCall::Act {
            table,
            seq: sim.seq,
            action: action.to_json().canonical(),
        },
    )
}

/// One heat of `game` that a newcomer with a grant's bound MINE starts against seven house
/// seats. The newcomer opens every round. At a game whose phases are open (the test game
/// `breaks`) it taps once a round; at Roulette with lanterns it seals a lantern and reveals it.
/// Returns the chain, every event, and the stages a table was
/// in when the table layer was read back.
fn heat(game: GameId, restore: bool) -> (Sim, Vec<Event>, BTreeSet<String>) {
    let mut sim = Sim::new(1, |r| r.house_seats = true);
    sim.restore = restore;
    let newcomer = id(5_000);
    let grant = TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    assert_eq!(
        sim.kernel.accounts[&newcomer].bound,
        sim.kernel.grant(false)
    );
    let send = sim.enter_game(newcomer, 0, game);
    let mut events = sim.block(200, vec![send]);
    let mut table = None;
    for _ in 0..3 {
        events.extend(sim.block(200, Vec::new()));
        if let Some((t, _)) = seated(&events).first() {
            table = Some(*t);
            break;
        }
    }
    let table = table.expect("the newcomer is seated within three blocks of the buy-in");
    let seat = sim.tables.table(table).unwrap().seat_of(&newcomer).unwrap();
    let mut acted = None;
    let mut opened = None;
    let mut reveal: Option<(u32, Action)> = None;
    for _ in 0..1_000 {
        let Some(t) = sim.tables.table(table) else {
            break;
        };
        let leaf = Json::parse(std::str::from_utf8(&t.leaf()).unwrap()).unwrap();
        let summary = leaf.get("summary").unwrap();
        let stage = summary.get("stage").and_then(|s| s.get("t"));
        let stage = stage.and_then(|t| t.as_str()).unwrap().to_string();
        let round = summary.get("round").and_then(|r| r.as_int()).unwrap() as u32;
        let acting = summary.get("acting").and_then(|a| a.as_bool()).unwrap();
        let phase = leaf.get("heat").and_then(|h| h.get("phaseIndex"));
        let phase = phase.and_then(|p| p.as_int()).unwrap() as usize;
        let mut sends = Vec::new();
        if stage == "opening" {
            if opened != Some(round) {
                opened = Some(round);
                sends.push(sim.open(newcomer, table, round));
            }
        } else if stage == "reveal" {
            if let Some((_, action)) = reveal.take_if(|(r, _)| *r == round) {
                sends.push(act(&mut sim, newcomer, table, &action));
            }
        } else if acting && acted != Some(round) {
            acted = Some(round);
            if game == SKILL_ROULETTE {
                // Lantern n+1 in spin n; in the tie spin the spare lantern, worth 1.
                let salt = keccak256(&[round as u8]);
                let worth = if round < 8 { i64::from(round) + 1 } else { 1 };
                let call = [Action::new("day").with_int("worth", worth)];
                let (seal, open) = seal_and_reveal(table, phase, seat, &salt, &call);
                sends.push(act(&mut sim, newcomer, table, &seal));
                reveal = Some((round, open));
            } else {
                sends.push(act(&mut sim, newcomer, table, &Action::new("tap")));
            }
        }
        events.extend(sim.block(200, sends));
        assert!(sim.results.iter().all(|r| r.is_ok()), "{:?}", sim.results);
    }
    assert_eq!(sim.tables.stats.settled, 1, "the heat was played and paid");
    assert_eq!(sim.tables.stats.missed, 0, "nothing was missed or withheld");
    let stages = std::mem::take(&mut sim.restored_in);
    (sim, events, stages)
}

fn survives(game: GameId, stages: &[&str]) {
    let (plain, events, _) = heat(game, false);
    let (restored, events_restored, seen) = heat(game, true);
    for stage in stages {
        assert!(
            seen.contains(*stage),
            "no snapshot in stage {stage}: {seen:?}"
        );
    }
    assert!(events == events_restored, "the heats differ");
    assert!(plain.kernel == restored.kernel, "the money differs");
    assert!(plain.tables.encode() == restored.tables.encode());
}

#[test]
fn an_open_table_read_back_from_its_bytes_in_every_block_of_a_heat_is_the_same_table() {
    // The stage `house` holds an open betting phase at its close until the house seats' draw is
    // known. No game on the chain has open phases now; the test game keeps the path proven.
    survives(BREAKS, &["play", "house", "opening", "seed"]);
}

#[test]
fn a_roulette_table_read_back_from_its_bytes_in_every_block_of_a_heat_is_the_same_table() {
    // The stages `reveal` and `revealed` hold seals, and then what each seat revealed.
    survives(
        SKILL_ROULETTE,
        &["play", "reveal", "revealed", "opening", "seed"],
    );
}

#[test]
fn a_lobby_read_back_from_its_bytes_keeps_the_game_each_buy_in_asked_for_and_its_house_seats() {
    let mut sim = Sim::new(4, |r| r.house_seats = true);
    sim.restore = true;
    // Three ask for Dragon Tiger, one for nothing; a newcomer brings house seats to its lobby.
    let mut sends: Vec<Send> = (0..3)
        .map(|i| sim.enter_game(user(i), 0, SKILL_DRAGON_TIGER))
        .collect();
    sends.push(sim.enter(user(3), 0));
    sim.block(200, sends);
    let newcomer = id(5_000);
    let grant = TxBody::FaucetGrant {
        to: newcomer,
        daily: false,
    };
    sim.block(200, vec![Send::Kernel(faucet_operator(), grant)]);
    {
        let acct = sim.kernel.accounts.get_mut(&newcomer).unwrap();
        acct.bound += acct.mine;
        acct.mine = 0;
    }
    let send = sim.enter_game(newcomer, 0, SKILL_DRAGON_TIGER);
    sim.block(200, vec![send]);
    // The block after: the house seats are entrants of that game, and the layer was read back.
    sim.block(200, Vec::new());
    let events = sim.run(600);
    let games: Vec<GameId> = events
        .iter()
        .filter_map(|e| match e {
            Event::Seated { game, .. } => Some(*game),
            _ => None,
        })
        .collect();
    assert_eq!(
        games,
        vec![SKILL_DRAGON_TIGER],
        "the newcomer's game was seated"
    );
    // The three that asked for Dragon Tiger and the one that asked for nothing still wait, each
    // for its own game.
    let lobby = mine_kernel::Lobby { tier: 0, room: 0 };
    let waiting = &sim.tables.lobby(&lobby).unwrap().entrants;
    assert_eq!(waiting.len(), 4);
    assert_eq!(waiting[&user(3)].game, None);
    assert!((0..3).all(|i| waiting[&user(i)].game == Some(SKILL_DRAGON_TIGER)));
}
