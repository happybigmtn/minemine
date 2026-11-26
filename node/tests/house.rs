//! The casino through the node (`docs/build/CASINO-SPEC.md`; `docs/build/HOUSE-API.md`): a book
//! quoted by the casino layer and held by the kernel, drawn from the seed of the view after its
//! block, settled by the engine's rules, its EDGE issued, and every leaf under the root; a bare
//! kernel book and a bad book refused; EDGE eligible after a close and claimed in the general
//! lane; a snapshot with a round open.
use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::{bc, dt, BACCARAT, DRAGON_TIGER, ROULETTE};
use mine_house::{Bet, HouseAct, HouseBet};
use mine_kernel::{AccountId, GameId, TxBody, MINE};
use mine_node::{
    exec::Outcome,
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call, Lane},
};

/// A day of 24 hours of 10 seconds: closes come within a test.
const HOUR_MS: u64 = 10_000;

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(HOUR_MS),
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

fn book(game: GameId, bets: &[(u64, u128)]) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game,
        bets: bets
            .iter()
            .map(|&(kind, amount)| Bet { kind, amount })
            .collect(),
    })
}

fn ok(outcome: &Outcome) {
    for r in &outcome.receipts {
        assert!(r.ok, "refused: {}", r.why);
    }
}

/// Blocks until the casino layer holds no open round.
fn until_settled(sim: &mut Sim) {
    for _ in 0..5 {
        if sim.chain.houses.rounds().count() == 0 {
            return;
        }
        sim.block(200, vec![]);
    }
    assert_eq!(sim.chain.houses.rounds().count(), 0, "the round settled");
}

#[test]
fn a_roulette_book_settles_from_the_next_views_seed_and_earns_its_edge() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    assert_eq!(sim.chain.kernel.house.cash, 35_000_000 * MINE);
    let before = sim.chain.kernel.accounts[&who].mine;
    // Straight up on 17 and Red, a MINE each.
    let seventeen = mine_house::games::roulette::roster()
        .iter()
        .position(|b| {
            *b == mine_edge_rules::american_roulette::Bet::Straight(
                mine_edge_rules::american_roulette::Pocket::Number(17),
            )
        })
        .unwrap() as u64;
    let red = 153;
    assert_eq!(
        mine_house::games::roulette::roster()[red as usize],
        mine_edge_rules::american_roulette::Bet::Red
    );
    let txs = sim.sign(vec![(
        &player,
        book(ROULETTE, &[(seventeen, MINE), (red, MINE)]),
    )]);
    let sent: [u8; 32] = txs[0].id().as_ref().try_into().unwrap();
    ok(&sim.block(200, txs));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before - 2 * MINE);
    let open = sim
        .chain
        .houses
        .rounds()
        .next()
        .expect("an open round")
        .clone();
    // C = 2 MINE x 1/19, frozen at acceptance.
    assert_eq!(open.quote.cost, 2 * MINE / 19);
    // 17 is black: a straight-up win less the Red stake.
    assert_eq!(open.quote.max_profit, 34 * MINE);
    until_settled(&mut sim);
    let record = &sim.chain.houses.settled_records(&who)[0];
    // The record names the transaction that sent its book (CASINO-GRILL finding 5).
    assert_eq!(record.tx, sent);
    let returned: u128 = record.returns.iter().sum();
    let pocket = mine_edge_rules::american_roulette::Pocket::from_index(record.outcome[0]);
    let expect = mine_house::round::settle(
        ROULETTE,
        &[
            Bet {
                kind: seventeen,
                amount: MINE,
            },
            Bet {
                kind: red,
                amount: MINE,
            },
        ],
        &[pocket.index()],
    )
    .unwrap();
    let capped = (2 * MINE / 19).min(mine_kernel::num::part(2 * MINE, 99));
    assert_eq!(record.returns, expect.returns, "the engine's settlement");
    assert_eq!(record.edge, capped);
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - 2 * MINE + returned
    );
    // D-505 removed per-account totals and recent UI leaves from consensus state.
    let totals = sim.chain.houses.totals(&who, ROULETTE);
    assert_eq!(totals.rounds, 0);
    // EDGE is pending, from the day it settled.
    let edge = mine_kernel::house::edge_of(&sim.chain.kernel, &who);
    assert_eq!(edge.pending.iter().map(|(_, u)| *u).sum::<u128>(), capped);
    // Consensus leaves are under the root; removed UI leaves prove absent.
    for key in [
        mine_node::exec::house_key(&mine_house::state::totals_key(&who, ROULETTE)),
        mine_node::exec::house_key(&mine_house::state::recent_key(&who)),
    ] {
        let (leaf, _) = sim.chain.prove(&key);
        assert!(leaf.is_none(), "UI leaf must be absent under D-505: {key:?}");
    }
    for key in [
        mine_node::exec::house_bank_key(),
        mine_node::exec::edge_key(&who),
        mine_node::exec::house_pending_key(
            sim.chain.kernel.day + sim.chain.kernel.params.house_edge_lock_days,
        ),
    ] {
        let (leaf, _) = sim.chain.prove(&key);
        assert!(leaf.is_some(), "{key:?}");
    }
    let leaf = sim.chain.prove(&mine_node::exec::edge_key(&who)).0.unwrap();
    assert_eq!(
        mine_node::kcodec::read_edge_account(&leaf),
        sim.chain.kernel.house_edge.get(&who).cloned()
    );
}

#[test]
fn a_dragon_tiger_book_settles_by_the_engines_rule() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    let bets = [
        (dt::DRAGON, 2 * MINE),
        (dt::TIGER, MINE),
        (dt::TIE, MINE / 2),
    ];
    let txs = sim.sign(vec![(&player, book(DRAGON_TIGER, &bets))]);
    ok(&sim.block(200, txs));
    until_settled(&mut sim);
    let record = sim.chain.houses.settled_records(&who)[0].clone();
    let o = &record.outcome;
    let card = |rank, suit| mine_edge_rules::card::Card { rank, suit };
    let d = mine_edge_rules::dragon_tiger::Round {
        dragon: card(o[0], o[1]),
        tiger: card(o[2], o[3]),
    };
    let drawn = [d.dragon.rank, d.dragon.suit, d.tiger.rank, d.tiger.suit];
    let list: Vec<Bet> = bets
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    assert_eq!(
        record.returns,
        mine_house::round::settle(DRAGON_TIGER, &list, &drawn)
            .unwrap()
            .returns
    );
    // C: 3 MINE x 31/830 and half a MINE x 43/415.
    let q = mine_house::round::quote(DRAGON_TIGER, &list).unwrap();
    let stake: u128 = list.iter().map(|b| b.amount).sum();
    assert_eq!(record.edge, q.cost.min(mine_kernel::num::part(stake, 99)));
}

#[test]
fn a_zenith_book_settles_by_the_engines_rule_with_suited_tie_beside_it() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    // Baccarat, the Adit's Zenith: all five of its bets in one book.
    let bets = [
        (bc::PLAYER, 2 * MINE),
        (bc::BANKER, MINE),
        (bc::TIE, MINE / 2),
        (bc::PLAYER_TWIN, MINE / 10),
        (bc::BANKER_TWIN, MINE / 10),
    ];
    let txs = sim.sign(vec![(&player, book(BACCARAT, &bets))]);
    ok(&sim.block(200, txs));
    until_settled(&mut sim);
    let record = sim.chain.houses.settled_records(&who)[0].clone();
    // Twelve bytes, a hand the rule deals, settled by the rule.
    assert_eq!(record.outcome.len(), 12);
    let hand = mine_house::games::zenith::hand_of(&record.outcome).expect("a dealt hand");
    let list: Vec<Bet> = bets
        .iter()
        .map(|&(kind, amount)| Bet { kind, amount })
        .collect();
    let by_rule: Vec<u128> = bets
        .iter()
        .map(|&(kind, amount)| {
            mine_edge_rules::baccarat::settlement(
                mine_house::games::zenith::target(kind).unwrap(),
                amount,
                &hand,
            )
        })
        .collect();
    assert_eq!(record.returns, by_rule);
    let q = mine_house::round::quote(BACCARAT, &list).unwrap();
    let stake: u128 = list.iter().map(|b| b.amount).sum();
    assert_eq!(record.edge, q.cost.min(mine_kernel::num::part(stake, 99)));
    // Mist's Suited Tie on game 101 is taken and earns its own C, 58/415 (capped at 99 bps).
    let txs = sim.sign(vec![(
        &player,
        book(DRAGON_TIGER, &[(dt::SUITED_TIE, MINE)]),
    )]);
    ok(&sim.block(200, txs));
    until_settled(&mut sim);
    let record = sim
        .chain
        .houses
        .settled_records(&who)
        .iter()
        .find(|r| r.game == DRAGON_TIGER)
        .cloned()
        .expect("the Suited Tie book settled");
    assert_eq!(
        record.edge,
        (MINE * 58 / 415).min(mine_kernel::num::part(MINE, 99))
    );
}

#[test]
fn a_bare_kernel_book_and_a_bad_book_are_refused() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let body = TxBody::HouseBet {
        hand: None,
        round: 0,
        game: ROULETTE,
        stake: MINE,
        most_stake: MINE,
        max_profit: 0,
        cost: MINE,
        cost_frac: 0,
        long: false,
        shared: None,
        returns: Vec::new(),
        feed: 0,
    };
    let txs = sim.sign(vec![(&player, Call::Kernel(body))]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "node/bare-house-bet");
    for (call, why) in [
        (book(ROULETTE, &[(159, MINE)]), "house/no-such-bet"),
        (book(ROULETTE, &[(0, MINE / 20)]), "house/stake"),
        (book(GameId(6), &[(0, MINE)]), "house/no-such-game"),
        // Kinds 5 to 7 are Mist's depth bets since lane/rules-mist; 8 is no bet.
        (book(DRAGON_TIGER, &[(8, MINE)]), "house/no-such-bet"),
    ] {
        let txs = sim.sign(vec![(&player, call)]);
        let out = sim.block(200, txs);
        assert_eq!(out.receipts[0].why, why);
    }
    // No game of this slice takes a choice.
    let txs = sim.sign(vec![(&player, book(ROULETTE, &[(0, MINE)]))]);
    ok(&sim.block(200, txs));
    let round = sim.chain.houses.rounds().next().unwrap().id;
    let txs = sim.sign(vec![(
        &player,
        Call::HouseAct(HouseAct {
            round,
            step: 0,
            action: 0,
        }),
    )]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "house/not-now");
}

#[test]
fn edge_becomes_eligible_after_a_close_and_a_claim_lands_in_the_balance() {
    mine_node::local::tune(Tuning {
        hour_ms: Some(HOUR_MS),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    let loc = Local {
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
    };
    let mut genesis = loc.genesis();
    genesis.params.fee_router_enabled = false;
    genesis.params.house_edge_lock_days = 0;
    genesis.params.house_solvent_streak_days = 0;
    let mut sim = Sim::on(loc, genesis.build().expect("genesis builds"));
    sim.check_root = true;
    let player = sim.local.player_key(2);
    let who = account(&player);
    let claim = Call::Kernel(TxBody::HouseClaim);
    assert_eq!(
        claim.lane(),
        Lane::General,
        "a claim runs in the general lane"
    );
    // Nothing to claim yet.
    let txs = sim.sign(vec![(&player, claim.clone())]);
    let out = sim.block(200, txs);
    assert!(!out.receipts[0].ok);
    // A losing-or-winning book on Red, then two days' closes: the first activates nothing and
    // the second makes the EDGE eligible and pays the day's earnings to holders.
    let txs = sim.sign(vec![(&player, book(ROULETTE, &[(153, 10 * MINE)]))]);
    ok(&sim.block(200, txs));
    until_settled(&mut sim);
    let day_ms = sim.chain.kernel.params.day_epochs * sim.chain.kernel.params.epoch_ms;
    for _ in 0..2 {
        sim.block(day_ms, vec![]);
    }
    // Another player loses books the house earns from, after the EDGE is eligible.
    let other = sim.local.player_key(3);
    for _ in 0..3 {
        let txs = sim.sign(vec![(&other, book(ROULETTE, &[(37, 5 * MINE)]))]);
        ok(&sim.block(200, txs));
        until_settled(&mut sim);
    }
    sim.block(day_ms, vec![]);
    let edge = mine_kernel::house::edge_of(&sim.chain.kernel, &who);
    assert_eq!(
        edge.eligible,
        (10 * MINE / 19).min(mine_kernel::num::part(10 * MINE, 99)),
        "eligible after the next close"
    );
    // The run is deterministic: the other player's books lost, and the close paid holders.
    assert!(
        sim.chain.kernel.house.committed > 0,
        "the close paid holders"
    );
    assert!(edge.accrued > 0);
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(&player, claim)]);
    ok(&sim.block(200, txs));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before + edge.accrued);
    assert_eq!(
        mine_kernel::house::edge_of(&sim.chain.kernel, &who).accrued,
        0
    );
}

#[test]
fn a_snapshot_keeps_an_open_round_and_the_root() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let txs = sim.sign(vec![(&player, book(DRAGON_TIGER, &[(dt::TIE, MINE)]))]);
    ok(&sim.block(200, txs));
    let round = sim.chain.houses.rounds().next().expect("open").id;
    let back = sim
        .chain
        .restore(&sim.chain.state_bytes())
        .expect("restores");
    assert_eq!(back.root(), sim.chain.root());
    assert!(back.houses.round(round).is_some());
    assert!(back.kernel.house_rounds.contains_key(&round));
}
