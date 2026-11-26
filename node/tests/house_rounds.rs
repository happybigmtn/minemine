//! The casino's kernel runs any game generically (`docs/build/HOUSE-API.md`, "Adding a game";
//! `docs/build/CASINO-SPEC.md`, Revision 3): two fixture games written only against the
//! game-definition interface (`mine_house::Game`), put in the casino layer's registry and switched
//! on by their kernel flags, and nothing else changed. They are test fixtures of the interface,
//! not games of the casino.
//!
//! - **The ladder**, a round of many steps: every climb is drawn from the seed of the view after
//!   the block of the choice that asked for it; the worst case (a double, then the top rung) is
//!   reserved at acceptance; each step credits C on what is then at risk; a double locks more of
//!   the player's MINE; a round whose time for a choice runs out takes the game's timeout rule
//!   (it cashes out); and neither the hour sweep nor a gap returns it once a climb is drawn.
//! - **The pool**, a shared round: books join for a window, are one exposure, and settle together
//!   on one outcome, losers first.
use commonware_cryptography::{ed25519, Signer as _};
use mine_edge_rules::law::Frac;
use mine_house::draw::Draws;
use mine_house::games::{dragon_tiger::DragonTiger, roulette::Roulette, Registry};
use mine_house::{
    Bet, Charge, Entry, Game, HouseAct, HouseBet, Houses, Sharing, Stage, Step, Timeout, Worst,
};
use mine_kernel::{AccountId, GameId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

const LADDER: GameId = GameId(120);
const POOL: GameId = GameId(121);
const STEEP: GameId = GameId(122);
const SHORT: GameId = GameId(123);

/// A climb survives on 9 of 20; a rung doubles the value; three rungs is the top, eight times.
/// Its C per unit at risk and the worst case it declares are the fixture's own, so that one
/// ladder can put more than its stake at risk at a step (`STEEP`) and another can declare a
/// worst case its paths pass (`SHORT`).
struct Ladder {
    id: GameId,
    edge: Frac,
    /// The maximum profit it declares, as a fraction of its stake.
    profit: (u128, u128),
}

const CLIMB: u8 = 0;
const CASH: u8 = 1;
const DOUBLE: u8 = 2;
const TOP: u8 = 3;
const EDGE: Frac = Frac { num: 1, den: 10 };

/// The ladder of the first tests: a double, then the top rung, 16 back on 2 staked.
static LADDER_GAME: Ladder = Ladder {
    id: LADDER,
    edge: EDGE,
    profit: (14, 1),
};
/// C at half of what is at risk: the second climb's C, on four times the stake, is twice it.
static STEEP_GAME: Ladder = Ladder {
    id: STEEP,
    edge: Frac { num: 1, den: 2 },
    profit: (14, 1),
};
/// A worst case of half the stake, which a cash-out at the first rung passes.
static SHORT_GAME: Ladder = Ladder {
    id: SHORT,
    edge: EDGE,
    profit: (1, 2),
};

impl Ladder {
    /// What is shown: the rung reached, and whether the stake was doubled.
    fn rung(shown: &[u8]) -> (u8, bool) {
        (shown[0], shown[1] == 1)
    }

    /// One climb from `rung`: survive and go up, or bust.
    fn climb(&self, bets: &[Bet], stake: u128, rung: u8, doubled: bool, draws: &mut Draws) -> Step {
        let up = draws.int(20) < 9;
        if !up {
            return Step::Done {
                outcome: vec![rung, u8::from(doubled), 0],
                returns: vec![0; bets.len()],
            };
        }
        let rung = rung + 1;
        if rung == TOP {
            return Step::Done {
                outcome: vec![rung, u8::from(doubled), 1],
                returns: vec![stake << rung],
            };
        }
        Step::Open {
            shown: vec![rung, u8::from(doubled)],
            // C on what the next climb puts at risk: the value reached.
            charges: vec![Charge {
                amount: stake << rung,
                edge: self.edge,
            }],
        }
    }
}

impl Game for Ladder {
    fn id(&self) -> GameId {
        self.id
    }
    fn name(&self) -> &'static str {
        "ladder (fixture)"
    }
    fn catalogue(&self) -> Vec<Entry> {
        vec![Entry {
            kind: 0,
            label: "climb".into(),
            mnemonic: "c".into(),
            wager: "fixture.ladder",
            pays: 7,
            ratio: None,
            half_on_tie: false,
            edge: self.edge,
            removable: false,
        }]
    }
    fn worst(&self, bets: &[Bet]) -> Option<Worst> {
        let stake = bets.first()?.amount;
        Some(Worst {
            most_stake: 2 * stake,
            max_profit: stake * self.profit.0 / self.profit.1,
        })
    }
    fn open(&self, bets: &[Bet], draws: &mut Draws) -> Option<Step> {
        Some(self.climb(bets, bets.first()?.amount, 0, false, draws))
    }
    fn raise(
        &self,
        bets: &[Bet],
        _stake: u128,
        shown: &[u8],
        choice: u8,
    ) -> Result<u128, &'static str> {
        match (choice, Ladder::rung(shown)) {
            (CLIMB | CASH, _) => Ok(0),
            (DOUBLE, (_, false)) => Ok(bets[0].amount),
            _ => Err("house/not-now"),
        }
    }
    fn act(
        &self,
        bets: &[Bet],
        stake: u128,
        shown: &[u8],
        choice: u8,
        draws: &mut Draws,
    ) -> Option<Step> {
        let (rung, doubled) = Ladder::rung(shown);
        match choice {
            CLIMB => Some(self.climb(bets, stake, rung, doubled, draws)),
            DOUBLE => Some(self.climb(bets, stake, rung, true, draws)),
            CASH => Some(Step::Done {
                outcome: vec![rung, u8::from(doubled), 2],
                returns: vec![stake << rung],
            }),
            _ => None,
        }
    }
    fn decision_ms(&self) -> u64 {
        2_000
    }
    fn timeout(&self, _bets: &[Bet], _shown: &[u8]) -> Timeout {
        Timeout::Choose(CASH)
    }
}

/// Everyone watches one draw on 3: heads, tails or the house's.
struct Pool;

impl Game for Pool {
    fn id(&self) -> GameId {
        POOL
    }
    fn name(&self) -> &'static str {
        "pool (fixture)"
    }
    fn catalogue(&self) -> Vec<Entry> {
        ["heads", "tails"]
            .iter()
            .enumerate()
            .map(|(i, l)| Entry {
                kind: i as u64,
                label: (*l).into(),
                mnemonic: l[..1].into(),
                wager: "fixture.pool",
                pays: 1,
                ratio: None,
                half_on_tie: false,
                edge: Frac { num: 1, den: 3 },
                removable: false,
            })
            .collect()
    }
    fn sharing(&self) -> Sharing {
        Sharing::Shared { window_ms: 1_000 }
    }
    fn outcomes(&self) -> Vec<Vec<u8>> {
        vec![vec![0], vec![1], vec![2]]
    }
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(3) as u8]
    }
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [o] = *outcome else { return None };
        (o < 3).then(|| {
            bets.iter()
                .map(|b| {
                    if u64::from(o) == b.kind {
                        2 * b.amount
                    } else {
                        0
                    }
                })
                .collect()
        })
    }
}

static FIXTURES: Registry = Registry(&[
    &Roulette,
    &DragonTiger,
    &LADDER_GAME,
    &Pool,
    &STEEP_GAME,
    &SHORT_GAME,
]);

/// The local network with the fixture games' kernel flags on and the casino layer playing them.
fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    let local = Local {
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
    let mut genesis = local.genesis();
    genesis.params.house.games |= (1 << 20) | (1 << 21) | (1 << 22) | (1 << 23);
    let mut chain = genesis.build().expect("the genesis builds");
    chain.houses = Houses::with(FIXTURES);
    let mut sim = Sim::on(local, chain);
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

fn act(round: u64, step: u32, action: u8) -> Call {
    Call::HouseAct(HouseAct {
        round,
        step,
        action,
    })
}

/// Blocks of 200 ms until the round is waiting for a choice or is gone.
fn until_choice(sim: &mut Sim, round: u64) -> Option<u32> {
    for _ in 0..6 {
        match sim.chain.houses.round(round) {
            None => return None,
            Some(r) if matches!(r.stage, Stage::Choose { .. }) => return Some(r.step),
            Some(_) => {
                sim.block(200, vec![]);
            }
        }
    }
    panic!("the round neither waited for a choice nor settled");
}

fn ok(sim: &mut Sim, calls: Vec<(&ed25519::PrivateKey, Call)>) {
    let txs = sim.sign(calls);
    for r in &sim.block(200, txs).receipts {
        assert!(r.ok, "refused: {}", r.why);
    }
}

#[test]
fn a_round_of_many_steps_runs_with_its_worst_case_reserved_and_its_c_credited_per_step() {
    let mut sim = sim();
    let player = sim.local.player_key(0);
    let who = account(&player);
    let mut climbed_once = false;
    // Rounds until one survives its first climb (9 in 20; the run is deterministic).
    for _ in 0..20 {
        let before = sim.chain.kernel.accounts[&who].mine;
        let open_before = sim.chain.kernel.house.open_profit;
        ok(&mut sim, vec![(&player, book(LADDER, &[(0, MINE)]))]);
        let id = sim.chain.kernel.house.next_round - 1;
        let k = sim.chain.kernel.house_rounds[&id];
        // The worst case, reserved at acceptance: a double and the top rung.
        assert_eq!(
            (k.stake, k.most_stake, k.max_profit),
            (MINE, 2 * MINE, 14 * MINE)
        );
        assert_eq!(sim.chain.kernel.house.open_profit, open_before + 14 * MINE);
        assert_eq!(k.cost, MINE / 10, "C on the first climb's stake");
        let Some(step) = until_choice(&mut sim, id) else {
            // Bust on the first climb: the stake lost, EDGE on the one step at risk.
            assert_eq!(sim.chain.kernel.accounts[&who].mine, before - MINE);
            continue;
        };
        climbed_once = true;
        let k = sim.chain.kernel.house_rounds[&id];
        assert!(k.decided, "an outcome exists");
        // Rung 1: C on the next climb's two MINE at risk.
        assert_eq!(k.cost, MINE / 10 + 2 * MINE / 10);
        let shown = sim.chain.houses.round(id).unwrap().shown.clone();
        assert_eq!(shown, vec![1, 0], "only what was shown, no future draw");
        // A double: the kernel locks another MINE from the player.
        let mine = sim.chain.kernel.accounts[&who].mine;
        ok(&mut sim, vec![(&player, act(id, step, DOUBLE))]);
        let k = sim.chain.kernel.house_rounds.get(&id).copied();
        assert_eq!(sim.chain.kernel.accounts[&who].mine, mine - MINE);
        assert_eq!(k.map(|k| k.stake), Some(2 * MINE));
        // A second double is refused by the rules before it is drawn.
        if let Some(step) = until_choice(&mut sim, id) {
            let txs = sim.sign(vec![(&player, act(id, step, DOUBLE))]);
            let out = sim.block(200, txs);
            assert_eq!(out.receipts[0].why, "house/not-now");
            // A stale step is refused too.
            let txs = sim.sign(vec![(&player, act(id, step + 5, CASH))]);
            let out = sim.block(200, txs);
            assert_eq!(out.receipts[0].why, "house/not-now");
            // Cash out at rung 2: four times the doubled stake.
            let mine = sim.chain.kernel.accounts[&who].mine;
            ok(&mut sim, vec![(&player, act(id, step, CASH))]);
            until_choice(&mut sim, id);
            assert!(sim.chain.houses.round(id).is_none());
            assert_eq!(sim.chain.kernel.accounts[&who].mine, mine + 8 * MINE);
        }
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        break;
    }
    assert!(climbed_once);
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_round_whose_time_runs_out_takes_its_games_timeout_rule_and_is_never_refunded() {
    let mut sim = sim();
    let player = sim.local.player_key(1);
    let who = account(&player);
    for _ in 0..20 {
        ok(&mut sim, vec![(&player, book(LADDER, &[(0, MINE)]))]);
        let id = sim.chain.kernel.house.next_round - 1;
        if until_choice(&mut sim, id).is_none() {
            continue;
        }
        // No choice for longer than the game allows: it cashes out at rung 1.
        let mine = sim.chain.kernel.accounts[&who].mine;
        let edge = sim.chain.kernel.house_rounds[&id].cost;
        sim.block(2_500, vec![]);
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        assert!(
            sim.chain.houses.round(id).is_none(),
            "timed out and settled"
        );
        assert_eq!(sim.chain.kernel.accounts[&who].mine, mine + 2 * MINE);
        let record = &sim.chain.houses.settled_records(&who)[0];
        assert_eq!(record.outcome, vec![1, 0, 2]);
        let stake = sim.chain.houses.round(id).map_or(MINE, |r| r.quote.stake);
        assert_eq!(record.edge, edge.min(mine_kernel::num::part(stake, 99)));
        return;
    }
    panic!("no round survived its first climb");
}

#[test]
fn a_decided_round_outlives_the_hour_sweep_and_settles_by_its_rule() {
    // A game with no timeout leaves a decided round waiting; the hour sweep returns only rounds
    // with no outcome.
    let mut sim = sim();
    let player = sim.local.player_key(2);
    let who = account(&player);
    for _ in 0..20 {
        ok(&mut sim, vec![(&player, book(LADDER, &[(0, MINE)]))]);
        let id = sim.chain.kernel.house.next_round - 1;
        let Some(step) = until_choice(&mut sim, id) else {
            continue;
        };
        // The ladder times out after two seconds; hold its choice open by climbing at once, then
        // let an hour and more pass between blocks: a gap.
        let gap = sim.chain.kernel.params.gap_ms;
        let txs = sim.sign(vec![(&player, act(id, step, CLIMB))]);
        let out = sim.block(200, txs);
        assert!(out.receipts[0].ok);
        sim.block(gap + 1, vec![]);
        let returned = sim
            .chain
            .houses
            .events
            .iter()
            .any(|e| matches!(e, mine_house::HouseEvent::Returned { round } if *round == id));
        assert!(!returned, "a decided round is never returned whole");
        for _ in 0..12 {
            sim.block(200, vec![]);
            if sim.chain.houses.round(id).is_none() {
                break;
            }
            if let Some(Stage::Choose { .. }) = sim.chain.houses.round(id).map(|r| r.stage) {
                sim.block(2_500, vec![]);
            }
        }
        assert!(
            sim.chain.houses.round(id).is_none(),
            "it settled by its rule"
        );
        assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
        assert_eq!(sim.chain.houses.settled_records(&who)[0].id, id);
        return;
    }
    panic!("no round survived its first climb");
}

#[test]
fn books_of_a_shared_round_are_one_exposure_and_settle_together_losers_first() {
    let mut sim = sim();
    let (a, b, c) = (
        sim.local.player_key(0),
        sim.local.player_key(1),
        sim.local.player_key(2),
    );
    ok(&mut sim, vec![(&a, book(POOL, &[(0, 10 * MINE)]))]);
    let first = sim.chain.kernel.house.next_round - 1;
    let sh = sim.chain.kernel.house_shared[&first].clone();
    assert_eq!((sh.books, sh.exposure), (1, 10 * MINE));
    // Tails against heads: together they risk nothing more on any outcome.
    ok(&mut sim, vec![(&b, book(POOL, &[(1, 10 * MINE)]))]);
    assert_eq!(sim.chain.kernel.house_shared[&first].exposure, 10 * MINE);
    ok(&mut sim, vec![(&c, book(POOL, &[(0, 10 * MINE)]))]);
    // Heads pays both heads books and takes the tails book's stake: 10 at worst, one exposure.
    let sh = sim.chain.kernel.house_shared[&first].clone();
    assert_eq!((sh.books, sh.exposure), (3, 10 * MINE));
    assert_eq!(sim.chain.kernel.house.open_profit, 10 * MINE);
    assert_eq!(sim.chain.houses.shared(first).unwrap().exposure, 10 * MINE);
    // Both layers' shared-round leaves are under the root and read back by their keys.
    let kernel_leaf = mine_node::exec::house_shared_key(first);
    assert!(sim.chain.leaf(&kernel_leaf).is_some());
    assert_eq!(
        sim.chain.prove(&kernel_leaf).0,
        sim.chain.leaf(&kernel_leaf)
    );
    let house_leaf = mine_node::exec::house_key(&mine_house::state::shared_key(first));
    assert!(sim.chain.leaf(&house_leaf).is_some());
    let ids: Vec<u64> = sim.chain.houses.shared(first).unwrap().books.clone();
    assert_eq!(ids.len(), 3);
    // The window closes; the seed of the view after it draws one outcome for every book.
    let mut settled = Vec::new();
    for _ in 0..12 {
        sim.block(400, vec![]);
        settled.extend(sim.chain.houses.events.iter().filter_map(|e| match e {
            mine_house::HouseEvent::Settled { round, .. } => Some(*round),
            _ => None,
        }));
        if settled.len() == 3 {
            break;
        }
    }
    assert_eq!(settled.len(), 3, "all three settled in one block");
    let outcomes: Vec<Vec<u8>> = [&a, &b, &c]
        .iter()
        .map(|k| sim.chain.houses.settled_records(&account(k))[0].outcome.clone())
        .collect();
    assert!(outcomes.iter().all(|o| *o == outcomes[0]), "one outcome");
    assert!(sim.chain.kernel.house_shared.is_empty());
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
    // A new book after the window opens a new shared round.
    ok(&mut sim, vec![(&a, book(POOL, &[(1, MINE)]))]);
    let next = sim.chain.kernel.house.next_round - 1;
    assert!(sim.chain.kernel.house_shared.contains_key(&next));
}

/// Rounds of `game` at a MINE until one reaches a choice at `rung`; its id, or none in 40.
fn to_rung(sim: &mut Sim, key: &ed25519::PrivateKey, game: GameId, rung: u8) -> Option<u64> {
    'round: for _ in 0..40 {
        ok(sim, vec![(key, book(game, &[(0, MINE)]))]);
        let id = sim.chain.kernel.house.next_round - 1;
        loop {
            let Some(step) = until_choice(sim, id) else {
                continue 'round;
            };
            if sim.chain.houses.round(id).unwrap().shown[0] == rung {
                return Some(id);
            }
            ok(sim, vec![(key, act(id, step, CLIMB))]);
        }
    }
    None
}

#[test]
fn a_later_step_may_put_more_than_the_stake_at_risk_and_its_round_still_ends() {
    // CASINO-GRILL review: the second climb of a ladder whose C is half of what is at risk
    // charges twice the stake. The kernel credits it; the round is never left decided with no way
    // to end, its stake locked and its worst case held for ever.
    let mut sim = sim();
    let player = sim.local.player_key(3);
    let who = account(&player);
    let id = to_rung(&mut sim, &player, STEEP, 2).expect("a round reached the second rung");
    let k = sim.chain.kernel.house_rounds[&id];
    assert!(k.decided);
    // Half a MINE at acceptance, one on the first climb's two, two on the second's four.
    assert_eq!(k.cost, MINE / 2 + MINE + 2 * MINE);
    let step = until_choice(&mut sim, id).unwrap();
    let mine = sim.chain.kernel.accounts[&who].mine;
    ok(&mut sim, vec![(&player, act(id, step, CASH))]);
    until_choice(&mut sim, id);
    assert!(sim.chain.houses.round(id).is_none(), "it settled");
    assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, mine + 4 * MINE);
    let record = &sim.chain.houses.settled_records(&who)[0];
    let stake = k.stake;
    assert_eq!(
        (record.id, record.edge),
        (id, (3 * MINE + MINE / 2).min(mine_kernel::num::part(stake, 99)))
    );
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_decided_round_whose_return_the_kernel_refuses_settles_at_its_frozen_most() {
    // CASINO-GRILL review: a game whose declared worst case a path passes. The kernel refuses the
    // return over the stake and the frozen maximum profit; a decided round is never given back, so
    // it settles at that most, once, instead of asking the kernel for a refund it must refuse in
    // every block for ever.
    let mut sim = sim();
    let player = sim.local.player_key(3);
    let who = account(&player);
    let id = to_rung(&mut sim, &player, SHORT, 1).expect("a round reached the first rung");
    assert!(sim.chain.kernel.house_rounds[&id].decided);
    assert_eq!(sim.chain.kernel.house_rounds[&id].max_profit, MINE / 2);
    let step = until_choice(&mut sim, id).unwrap();
    let mine = sim.chain.kernel.accounts[&who].mine;
    // Cashing out at rung 1 is two MINE back, more than the 1.5 the book may return.
    ok(&mut sim, vec![(&player, act(id, step, CASH))]);
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    assert!(sim.chain.houses.round(id).is_none(), "it settled");
    assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, mine + MINE + MINE / 2);
    let record = &sim.chain.houses.settled_records(&who)[0];
    assert_eq!(
        (record.id, record.returns.clone()),
        (id, vec![MINE + MINE / 2])
    );
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
    // Nothing waits to be retried.
    let out = sim.block(200, vec![]);
    assert!(out.receipts.is_empty());
    assert!(sim.chain.houses.rounds().next().is_none());
}

#[test]
fn a_refused_book_never_lowers_its_shared_rounds_exposure() {
    // CASINO-GRILL finding 6 (review): in one block, heads 10, then tails 10 that the kernel
    // refuses (a bad nonce), then heads 10 again. The kernel holds two heads books: 20 at worst.
    // A refused hedge must not have counted, or a winner is cut to a refund.
    let mut sim = sim();
    let (a, b, c) = (
        sim.local.player_key(0),
        sim.local.player_key(1),
        sim.local.player_key(2),
    );
    let mut txs = sim.sign(vec![(&a, book(POOL, &[(0, 10 * MINE)]))]);
    let hedge = book(POOL, &[(1, 10 * MINE)]);
    let nonce = sim.chain.next_nonce(&key_of(&b.public_key()), None, &hedge);
    txs.push(mine_node::types::Tx::sign_until(
        &sim.chain.config.chain_id,
        &b,
        nonce + 7,
        sim.chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS),
        hedge,
    ));
    txs.extend(sim.sign(vec![(&c, book(POOL, &[(0, 10 * MINE)]))]));
    let out = sim.block(200, txs);
    let oks: Vec<bool> = out.receipts.iter().map(|r| r.ok).collect();
    assert_eq!(oks, vec![true, false, true], "{:?}", out.receipts);
    let first = sim.chain.houses.rounds().next().unwrap().id;
    let sh = sim.chain.kernel.house_shared[&first].clone();
    assert_eq!((sh.books, sh.exposure), (2, 20 * MINE));
    assert_eq!(sim.chain.kernel.house.open_profit, 20 * MINE);
    assert_eq!(sim.chain.houses.shared(first).unwrap().exposure, 20 * MINE);
    // Whatever is drawn, both books settle by it; none is returned.
    let mut settled = 0;
    for _ in 0..12 {
        sim.block(400, vec![]);
        for e in &sim.chain.houses.events {
            match e {
                mine_house::HouseEvent::Settled { .. } => settled += 1,
                mine_house::HouseEvent::Returned { round } => panic!("round {round} returned"),
                _ => {}
            }
        }
        if settled == 2 {
            break;
        }
    }
    assert_eq!(settled, 2);
    let heads = sim.chain.houses.settled_records(&account(&a))[0].outcome == vec![0];
    for k in [&a, &c] {
        let r = &sim.chain.houses.settled_records(&account(k))[0];
        assert_eq!(r.returns, vec![if heads { 20 * MINE } else { 0 }]);
    }
    assert_eq!(sim.chain.kernel.house.open_profit, 0);
}

#[test]
fn a_round_whose_seed_comes_after_a_gap_settles_by_its_outcome() {
    // CASINO-GRILL review, the gap sweep: the block that carries a round's seed draws its
    // outcome, which is then public. A gap before that block must not give the round back
    // whole: the winner is paid and the loser loses.
    for pocket in [0u64, 153] {
        let mut sim = sim();
        let player = sim.local.player_key(0);
        let who = account(&player);
        let before = sim.chain.kernel.accounts[&who].mine;
        ok(
            &mut sim,
            vec![(&player, book(GameId(100), &[(pocket, MINE)]))],
        );
        let id = sim.chain.kernel.house.next_round - 1;
        sim.block(200, vec![]);
        assert!(
            matches!(
                sim.chain.houses.round(id).map(|r| r.stage),
                Some(Stage::Seed { .. })
            ),
            "the round still waits for its seed"
        );
        let gap = sim.chain.kernel.params.gap_ms;
        sim.block(gap + 1, vec![]);
        let returned = sim
            .chain
            .houses
            .events
            .iter()
            .any(|e| matches!(e, mine_house::HouseEvent::Returned { round } if *round == id));
        until_choice(&mut sim, id);
        assert!(!returned, "a round with an outcome is never returned whole");
        let record = &sim.chain.houses.settled_records(&who)[0];
        assert_eq!(record.id, id, "it settled by its outcome");
        let back: u128 = record.returns.iter().sum();
        assert_eq!(sim.chain.kernel.accounts[&who].mine, before - MINE + back);
    }
}
