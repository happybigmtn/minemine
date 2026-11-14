//! House mode through the node (GDD decision 143; `docs/build/HOUSE-API.md`): a bet held by the
//! kernel, drawn from the seed of the view after its block, settled with the fee to stakers, and
//! the account's house leaf written, every leaf under the root; a bare kernel bet refused;
//! Blackjack's choice; a snapshot with a round open.
use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::{BLACKJACK, ROULETTE};
use mine_house::{Bet, HouseAct, HouseBet, Stage};
use mine_kernel::{AccountId, GameId, TxBody, MINE};
use mine_node::{
    exec::Outcome,
    local::Local,
    sim::Sim,
    types::{key_of, Call},
};

fn sim() -> Sim {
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

fn bet(game: GameId, kind: u64, amount: u128) -> Call {
    Call::HouseBet(HouseBet {
        game,
        bets: vec![Bet { kind, amount }],
    })
}

fn ok(outcome: &Outcome) {
    for r in &outcome.receipts {
        assert!(r.ok, "refused: {}", r.why);
    }
}

#[test]
fn a_house_bet_settles_from_the_next_views_seed_and_writes_the_leaf() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    assert!(
        sim.chain.kernel.house.free >= 1_000_000 * MINE,
        "the bank took its loan"
    );
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(&player, bet(ROULETTE, (1 << 18) - 1, MINE))]);
    let first = sim.block(200, txs);
    ok(&first);
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before - MINE);
    assert_eq!(sim.chain.houses.rounds().count(), 1);
    // The next block carries the seed the round waits for, and settles it.
    let mut settled = false;
    for _ in 0..3 {
        sim.block(200, vec![]);
        if sim.chain.houses.rounds().count() == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled, "the round settled");
    let record = &sim.chain.houses.recent(&who)[0];
    let returned: u128 = record.returns.iter().sum();
    assert!(returned == 0 || returned == 2 * MINE);
    assert_eq!(record.fee, if returned > 0 { MINE / 50 } else { 0 });
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before - MINE + returned - record.fee
    );
    let totals = sim.chain.houses.totals(&who, ROULETTE);
    assert_eq!(
        (totals.rounds, totals.staked, totals.fees),
        (1, MINE, record.fee)
    );
    // The leaves are under the root and read back.
    for key in [
        mine_house::state::totals_key(&who, ROULETTE),
        mine_house::state::recent_key(&who),
    ] {
        let (leaf, _) = sim.chain.prove(&mine_node::exec::house_key(&key));
        assert!(leaf.is_some());
    }
    assert!(sim
        .chain
        .prove(&mine_node::exec::house_bank_key())
        .0
        .is_some());
}

#[test]
fn a_bare_kernel_house_bet_is_refused() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let body = TxBody::HouseBet {
        round: 0,
        game: ROULETTE,
        stake: MINE,
        cover: 0,
    };
    let txs = sim.sign(vec![(&player, Call::Kernel(body))]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "node/bare-house-bet");
    let txs = sim.sign(vec![(&player, bet(ROULETTE, 0, MINE))]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "house/bad-bets");
}

#[test]
fn blackjack_waits_for_a_choice_and_a_snapshot_keeps_the_round() {
    let mut sim = sim();
    let player = sim.local.player_key(2);
    let who = account(&player);
    // Deal until a hand that may hit is waiting for its choice.
    let mut waiting = None;
    for _ in 0..40 {
        let txs = sim.sign(vec![(&player, bet(BLACKJACK, 0, MINE))]);
        ok(&sim.block(200, txs));
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        waiting = sim
            .chain
            .houses
            .rounds()
            .find(|r| matches!(r.stage, Stage::Choose { .. }))
            .map(|r| (r.id, r.step));
        if waiting.is_some() {
            break;
        }
    }
    let (round, step) = waiting.expect("a hand that may hit");
    // The snapshot holds the open round, and its root is the chain's.
    let back = sim
        .chain
        .restore(&sim.chain.state_bytes())
        .expect("restores");
    assert_eq!(back.root(), sim.chain.root());
    assert!(back.houses.round(round).is_some());
    // Someone else's choice, and a choice for another step, are refused.
    let other = sim.local.player_key(3);
    let act = |step| {
        Call::HouseAct(HouseAct {
            round,
            step,
            action: 0,
        })
    };
    let txs = sim.sign(vec![(&other, act(step)), (&player, act(step + 1))]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "house/not-your-round");
    assert_eq!(out.receipts[1].why, "house/not-now");
    let txs = sim.sign(vec![(&player, act(step))]);
    ok(&sim.block(200, txs));
    for _ in 0..3 {
        sim.block(200, vec![]);
    }
    assert!(
        sim.chain.houses.round(round).is_none(),
        "the stand settled the hand"
    );
    assert!(sim.chain.houses.recent(&who).iter().any(|r| r.id == round));
}

#[test]
fn a_choice_not_made_in_time_stands() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    for _ in 0..40 {
        let txs = sim.sign(vec![(&player, bet(BLACKJACK, 0, MINE))]);
        ok(&sim.block(200, txs));
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        if sim
            .chain
            .houses
            .rounds()
            .any(|r| matches!(r.stage, Stage::Choose { .. }))
        {
            break;
        }
    }
    assert!(sim
        .chain
        .houses
        .rounds()
        .any(|r| matches!(r.stage, Stage::Choose { .. })));
    // Eleven seconds of blocks with no choice.
    for _ in 0..60 {
        sim.block(200, vec![]);
    }
    assert_eq!(sim.chain.houses.rounds().count(), 0);
}
