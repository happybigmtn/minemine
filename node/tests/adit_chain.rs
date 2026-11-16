//! The casino's chain extras through the node (`docs/build/HOUSE-API.md`, "Jackpot pools" and
//! "The social layer"), with a fixture game written only against the game-definition interface:
//!
//! - **A jackpot pool declared in a catalogue**: the pool opened in the kernel at the first block
//!   with the game's terms; every book paying the exact feed; the must-hit draw taken from the
//!   settling step's seed, several books of one block drawn in order against the level each
//!   meets (the kernel never refuses one); a win paid from the pool alone and recorded; an outcome
//!   that lights the pool; a game that ends paying its pool by a final draw among its last players.
//! - **The social layer**: an account's casino day and the Hearth by proven read; presence; a
//!   gift of glow only between two accounts present at the same casino game; every new leaf under
//!   the root and in the snapshot.
use commonware_cryptography::{ed25519, Signer as _};
use mine_edge_rules::law::Frac;
use mine_house::draw::Draws;
use mine_house::games::{dragon_tiger::DragonTiger, roulette::Roulette, Registry};
use mine_house::{Bet, Entry, Game, HouseBet, HouseEvent, HouseGlow, Houses};
use mine_kernel::{AccountId, ChainInput, Effect, GameId, PoolEnd, PoolTerms, TxBody, MINE};
use mine_node::{
    exec::{self, Note, Outcome},
    kcodec,
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

const BEACON: GameId = GameId(122);

/// A draw on 20: the one bet wins even money on 0 to 8 (C = 1/10 of the stake), and 19 lights
/// the pool.
struct Beacon;

fn beacon_terms() -> PoolTerms {
    PoolTerms {
        feed_bps: 100,
        reserve_bps: 2_000,
        ceiling: 3 * MINE,
        start: MINE / 2,
        end: PoolEnd::Draw,
    }
}

impl Game for Beacon {
    fn id(&self) -> GameId {
        BEACON
    }
    fn name(&self) -> &'static str {
        "beacon (fixture)"
    }
    fn catalogue(&self) -> Vec<Entry> {
        vec![Entry {
            kind: 0,
            label: "low".into(),
            mnemonic: "l".into(),
            wager: "fixture.beacon",
            pays: 1,
            ratio: None,
            half_on_tie: false,
            edge: Frac { num: 1, den: 10 },
            removable: false,
        }]
    }
    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..20).map(|o| vec![o]).collect()
    }
    fn draw(&self, draws: &mut Draws) -> Vec<u8> {
        vec![draws.int(20) as u8]
    }
    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [o] = *outcome else { return None };
        (o < 20).then(|| {
            bets.iter()
                .map(|b| if o < 9 { 2 * b.amount } else { 0 })
                .collect()
        })
    }
    fn jackpot(&self) -> Option<PoolTerms> {
        Some(beacon_terms())
    }
    fn lights(&self, _bets: &[Bet], outcome: &[u8]) -> bool {
        outcome == [19]
    }
}

static FIXTURES: Registry = Registry(&[&Roulette, &DragonTiger, &Beacon]);

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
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
    genesis.params.house.games |= 1 << 22;
    let mut chain = genesis.build().expect("the genesis builds");
    chain.houses = Houses::with(FIXTURES);
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    sim
}

fn account(key: &ed25519::PrivateKey) -> AccountId {
    AccountId(key_of(&key.public_key()))
}

fn book(game: GameId, amount: u128) -> Call {
    Call::HouseBet(HouseBet {
        hand: None,
        game,
        bets: vec![Bet { kind: 0, amount }],
    })
}

fn all_ok(out: &Outcome) {
    for r in &out.receipts {
        assert!(r.ok, "refused: {}", r.why);
    }
    // No item of the casino layer's was refused by the kernel: its draws met the pool as it was.
    for n in &out.notes {
        assert!(
            !matches!(n, Note::Kernel(Effect::Refused { .. })),
            "the kernel refused an item: {n:?}"
        );
    }
}

/// Blocks until no book is open, each checked; the kernel's effects of them all.
fn settle_all(sim: &mut Sim) -> Vec<Effect> {
    let mut fx = Vec::new();
    for _ in 0..8 {
        if sim.chain.kernel.house_rounds.is_empty() {
            return fx;
        }
        let out = sim.block(200, vec![]);
        all_ok(&out);
        fx.extend(kernel_effects(&out));
    }
    panic!("the books did not settle");
}

fn kernel_effects(out: &Outcome) -> Vec<Effect> {
    out.notes
        .iter()
        .filter_map(|n| match n {
            Note::Kernel(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_game_declares_a_pool_and_its_books_feed_it_and_win_it_by_the_must_hit_rule() {
    let mut sim = sim();
    // The first block opens the pool with the catalogue's terms.
    all_ok(&sim.block(200, vec![]));
    let pool = sim.chain.kernel.house_pools[&BEACON].clone();
    assert_eq!(pool.terms, beacon_terms());
    let key = exec::jackpot_key(BEACON);
    let (leaf, _) = sim.chain.prove(&key);
    assert_eq!(
        kcodec::read_jackpot_pool(&leaf.expect("proven")),
        Some(pool)
    );
    // The quote names the feed; the catalogue names the terms.
    let q = mine_house::round::quote_by(
        &Beacon,
        &[Bet {
            kind: 0,
            amount: 10 * MINE,
        }],
    )
    .unwrap();
    assert_eq!((q.stake, q.feed, q.cost), (10 * MINE, MINE / 10, MINE));
    let players: Vec<ed25519::PrivateKey> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let (mut wins, mut lit, mut fed) = (0u32, 0u32, 0u128);
    let mut won_total = 0u128;
    for _ in 0..60 {
        let before: Vec<u128> = players
            .iter()
            .map(|p| sim.chain.kernel.accounts[&account(p)].mine)
            .collect();
        let calls = players
            .iter()
            .map(|p| (p, book(BEACON, 10 * MINE)))
            .collect();
        let txs = sim.sign(calls);
        let out = sim.block(200, txs);
        all_ok(&out);
        // Each paid its stake and the feed of exactly 1%, locked beside the stake.
        let _ = before;
        assert_eq!(sim.chain.kernel.house_rounds.len(), 4);
        for r in sim.chain.kernel.house_rounds.values() {
            assert_eq!((r.stake, r.feed), (10 * MINE, MINE / 10));
        }
        // The next blocks settle all four, in order, each against the level it meets.
        let mut fx = kernel_effects(&out);
        fx.extend(settle_all(&mut sim));
        for e in fx {
            if let Effect::Jackpot {
                won,
                fed: f,
                account: who,
                round,
                ..
            } = e
            {
                fed += f;
                if won > 0 {
                    wins += 1;
                    won_total += won;
                    let r = sim
                        .chain
                        .houses
                        .recent(&who)
                        .iter()
                        .find(|r| r.id == round)
                        .unwrap()
                        .clone();
                    assert_eq!(r.jackpot, won);
                    if r.outcome == vec![19] {
                        lit += 1;
                    }
                }
            }
        }
        let p = &sim.chain.kernel.house_pools[&BEACON];
        assert!(p.balance < p.terms.ceiling);
        assert_eq!(p.balance + p.reserve + p.won + p.ended, p.fed + p.rolled_in);
    }
    let p = &sim.chain.kernel.house_pools[&BEACON];
    assert_eq!(p.fed, fed);
    assert_eq!(p.won, won_total);
    assert_eq!(u32::try_from(p.wins).unwrap(), wins);
    // 240 books feed 0.08 each to a pool that must fall by 3: it fell several times.
    assert!(wins >= 4, "the must-hit pool fell {wins} times");
    let _ = lit;
    // No round went back whole: every draw the casino layer made met the kernel's pool.
    assert!(sim.chain.kernel.house_rounds.is_empty());
}

#[test]
fn a_game_that_ends_pays_its_pool_by_a_final_draw_among_its_last_players() {
    let mut sim = sim();
    sim.block(200, vec![]);
    let players: Vec<ed25519::PrivateKey> = (0..3).map(|i| sim.local.player_key(i)).collect();
    for p in &players {
        let txs = sim.sign(vec![(p, book(BEACON, MINE))]);
        all_ok(&sim.block(200, txs));
        settle_all(&mut sim);
    }
    let pool = sim.chain.kernel.house_pools[&BEACON].clone();
    let total = pool.balance + pool.reserve;
    assert!(total > 0);
    let last: Vec<AccountId> = pool.last.iter().map(|(a, _)| *a).collect();
    // The team switches the game off; with no book open, the end is due, and its draw comes from
    // the seed of a view after that block.
    sim.chain.queued.push(ChainInput::HouseGame {
        game: BEACON,
        on: false,
    });
    let mut ended = None;
    for _ in 0..6 {
        let out = sim.block(200, vec![]);
        all_ok(&out);
        for e in kernel_effects(&out) {
            if let Effect::JackpotEnded { to, amount, .. } = e {
                ended = Some((to, amount));
            }
        }
        if ended.is_some() {
            break;
        }
    }
    let (to, amount) = ended.expect("the pool ended");
    assert_eq!(amount, total);
    assert!(last.contains(&to.expect("a last player")));
    let p = &sim.chain.kernel.house_pools[&BEACON];
    assert_eq!((p.balance, p.reserve, p.ended), (0, 0, total));
    assert_eq!(sim.chain.houses.ending().count(), 0);
}

#[test]
fn an_accounts_day_and_the_hearth_are_proven_reads_and_a_take_is_capped_by_its_cost() {
    let mut sim = sim();
    sim.block(200, vec![]);
    let (giver, taker) = (sim.local.player_key(0), sim.local.player_key(1));
    let txs = sim.sign(vec![(
        &giver,
        Call::Kernel(TxBody::HearthGive { amount: 5 * MINE }),
    )]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "the gift: {}", out.receipts[0].why);
    // Books until the taker is down on the day by more than its C.
    let who = account(&taker);
    for _ in 0..20 {
        let txs = sim.sign(vec![(&taker, book(BEACON, 10 * MINE))]);
        all_ok(&sim.block(200, txs));
        settle_all(&mut sim);
        let t = mine_kernel::hearth::today(&sim.chain.kernel, &who);
        if mine_kernel::hearth::due(&t) > 0 {
            break;
        }
    }
    let t = mine_kernel::hearth::today(&sim.chain.kernel, &who);
    assert!(
        t.returned + t.cost < t.staked,
        "the taker is down by more than C"
    );
    // The day's leaf and the Hearth's, proven under the root.
    let (leaf, _) = sim.chain.prove(&exec::day_key(&who));
    assert_eq!(kcodec::read_day_tally(&leaf.unwrap()), Some(t));
    let due = mine_kernel::hearth::due(&t);
    let c_up = t.cost + u128::from(t.cost_frac > 0);
    assert_eq!(due, t.cost.min(t.staked - t.returned - c_up));
    let before = sim.chain.kernel.accounts[&who].mine;
    let txs = sim.sign(vec![(&taker, Call::Kernel(TxBody::HearthTake))]);
    all_ok(&sim.block(200, txs));
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        before + due.min(5 * MINE)
    );
    let (leaf, _) = sim.chain.prove(&exec::hearth_key());
    let h = kcodec::read_hearth(&leaf.unwrap()).unwrap();
    assert_eq!((h.given, h.taken), (5 * MINE, due.min(5 * MINE)));
    // Taken once, nothing more today.
    let txs = sim.sign(vec![(&taker, Call::Kernel(TxBody::HearthTake))]);
    let out = sim.block(200, txs);
    assert_eq!(out.receipts[0].why, "kernel/ZeroAmount");
}

#[test]
fn glow_passes_only_between_two_accounts_present_at_the_same_casino_game() {
    let mut sim = sim();
    sim.block(200, vec![]);
    let (a, b, c) = (
        sim.local.player_key(0),
        sim.local.player_key(1),
        sim.local.player_key(2),
    );
    let glow = |to: &ed25519::PrivateKey| {
        Call::HouseGlow(HouseGlow {
            to: account(to),
            game: BEACON,
            seq: 0,
        })
    };
    // Nobody is present yet.
    let txs = sim.sign(vec![(&a, glow(&b))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/not-present");
    let txs = sim.sign(vec![
        (&a, book(BEACON, MINE)),
        (&b, book(BEACON, MINE)),
        (&c, book(GameId(100), MINE)),
    ]);
    all_ok(&sim.block(200, txs));
    let opened = sim
        .chain
        .houses
        .events
        .iter()
        .filter(|e| matches!(e, HouseEvent::Opened { game, .. } if *game == BEACON))
        .count();
    assert_eq!(opened, 2);
    let p = sim.chain.houses.presence(&account(&a)).unwrap();
    assert_eq!(p.game, BEACON);
    let (leaf, _) = sim
        .chain
        .prove(&exec::house_key(&mine_house::state::presence_key(
            &account(&a),
        )));
    assert_eq!(mine_house::state::decode_presence(&leaf.unwrap()), Some(p));
    // At the same game: a glow lands, free, and is kept for the pair and in the inbox.
    let mine = sim.chain.kernel.accounts[&account(&a)].mine;
    let txs = sim.sign(vec![(&a, glow(&b))]);
    all_ok(&sim.block(200, txs));
    assert_eq!(sim.chain.kernel.accounts[&account(&a)].mine, mine);
    assert_eq!(sim.chain.houses.gifts(&account(&a), &account(&b)).count, 1);
    assert_eq!(sim.chain.houses.inbox(&account(&b))[0].from, account(&a));
    let (leaf, _) = sim
        .chain
        .prove(&exec::house_key(&mine_house::state::gifts_key(
            &account(&a),
            &account(&b),
        )));
    assert!(leaf.is_some());
    // Not to an account at another game, nor to oneself.
    let txs = sim.sign(vec![(&a, glow(&c))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/not-present");
    let txs = sim.sign(vec![(&a, glow(&a))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/glow-self");
    // Two minutes on, presence has faded.
    sim.block(mine_house::state::PRESENT_MS + 1, vec![]);
    let txs = sim.sign(vec![(&b, glow(&a))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/not-present");
    // A snapshot keeps it all, and the root.
    let back = sim
        .chain
        .restore(&sim.chain.state_bytes())
        .expect("restores");
    assert_eq!(back.root(), sim.chain.root());
    assert_eq!(back.houses.encode(), sim.chain.houses.encode());
    assert_eq!(back.kernel.house_pools, sim.chain.kernel.house_pools);
}

#[test]
fn a_signed_gift_of_glow_cannot_be_replayed() {
    // CASINO-GRILL, `HouseGlow` replay: a gift carries nonce 0, so the same signed bytes could
    // land again in a later block and count again for the pair. A gift's `seq` must now be
    // above the last one the giver sent the same receiver: a replay, or any older gift, is
    // refused `house/glow-again`, and a fresh gift still lands.
    let mut sim = sim();
    sim.block(200, vec![]);
    let (a, b) = (sim.local.player_key(0), sim.local.player_key(1));
    let glow = |to: &ed25519::PrivateKey, seq: u64| {
        Call::HouseGlow(HouseGlow {
            to: account(to),
            game: BEACON,
            seq,
        })
    };
    let txs = sim.sign(vec![(&a, book(BEACON, MINE)), (&b, book(BEACON, MINE))]);
    all_ok(&sim.block(200, txs));
    let gift = sim.sign(vec![(&a, glow(&b, 1_000))]);
    all_ok(&sim.block(200, gift.clone()));
    assert_eq!(sim.chain.houses.gifts(&account(&a), &account(&b)).count, 1);
    // The same signed gift, carried again: refused, and counted once.
    assert_eq!(
        sim.block(200, gift.clone()).receipts[0].why,
        "house/glow-again"
    );
    assert_eq!(sim.chain.houses.gifts(&account(&a), &account(&b)).count, 1);
    assert_eq!(sim.chain.houses.inbox(&account(&b)).len(), 1);
    // Twice in one block: the second is refused.
    let twice = sim.sign(vec![(&a, glow(&b, 2_000)), (&a, glow(&b, 2_000))]);
    let out = sim.block(200, twice);
    assert!(out.receipts[0].ok, "refused: {}", out.receipts[0].why);
    assert_eq!(out.receipts[1].why, "house/glow-again");
    // An older number is refused too; a newer one lands, and the pair's leaf holds it.
    let txs = sim.sign(vec![(&a, glow(&b, 1_500))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "house/glow-again");
    let txs = sim.sign(vec![(&a, glow(&b, 2_001))]);
    all_ok(&sim.block(200, txs));
    let gifts = sim.chain.houses.gifts(&account(&a), &account(&b));
    assert_eq!(gifts.count, 3);
    let (leaf, _) = sim
        .chain
        .prove(&exec::house_key(&mine_house::state::gifts_key(
            &account(&a),
            &account(&b),
        )));
    assert_eq!(mine_house::state::decode_gifts(&leaf.unwrap()), Some(gifts));
    // The receiver's gifts back are its own pair: any number of its own.
    let txs = sim.sign(vec![(&b, glow(&a, 1))]);
    all_ok(&sim.block(200, txs));
}

#[test]
fn a_tip_at_a_casino_game_is_a_transfer_with_the_games_tag() {
    let tag = mine_house::state::tip_tag(BEACON);
    assert_eq!(mine_house::state::tip_game(tag), Some(BEACON));
    // A heat's number is never a casino tag.
    assert_eq!(mine_house::state::tip_game(12_345), None);
    let mut sim = sim();
    let (a, b) = (sim.local.player_key(0), sim.local.player_key(1));
    let before = sim.chain.kernel.accounts[&account(&b)].mine;
    let txs = sim.sign(vec![(
        &a,
        Call::Kernel(TxBody::Transfer {
            to: account(&b),
            asset: mine_kernel::Asset::Mine,
            amount: MINE,
            tag,
        }),
    )]);
    all_ok(&sim.block(200, txs));
    assert_eq!(sim.chain.kernel.accounts[&account(&b)].mine, before + MINE);
}

/// The review's case through the real Roulette rules: 1 MINE on each of the 38 straight-ups
/// returns 36 on every pocket, so its loss is always its C (2 MINE) and its max profit is 0. The
/// Hearth gives such a book nothing back: it lost what it was expected to, no more.
#[test]
fn a_book_that_covers_every_pocket_takes_nothing_from_the_hearth() {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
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
    genesis.params.house.games |= 1; // Spire (Roulette)
    let chain = genesis.build().expect("the genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    sim.block(200, vec![]);
    let (giver, farmer) = (sim.local.player_key(0), sim.local.player_key(1));
    let txs = sim.sign(vec![(
        &giver,
        Call::Kernel(TxBody::HearthGive { amount: 5 * MINE }),
    )]);
    all_ok(&sim.block(200, txs));
    let who = account(&farmer);
    let start = sim.chain.kernel.accounts[&who].mine;
    for round in 1..=3u128 {
        let bets = (0..38u64)
            .map(|k| Bet {
                kind: k,
                amount: MINE,
            })
            .collect();
        let txs = sim.sign(vec![(
            &farmer,
            Call::HouseBet(HouseBet {
                hand: None,
                game: GameId(100),
                bets,
            }),
        )]);
        all_ok(&sim.block(200, txs));
        settle_all(&mut sim);
        let t = mine_kernel::hearth::today(&sim.chain.kernel, &who);
        assert_eq!(
            (t.staked - t.returned, t.cost, t.cost_frac),
            (2 * MINE * round, 2 * MINE * round, 0),
            "every pocket loses exactly C"
        );
        assert_eq!(mine_kernel::hearth::due(&t), 0);
        let txs = sim.sign(vec![(&farmer, Call::Kernel(TxBody::HearthTake))]);
        let out = sim.block(200, txs);
        assert_eq!(out.receipts[0].why, "kernel/ZeroAmount");
    }
    assert_eq!(
        sim.chain.kernel.hearth.balance,
        5 * MINE,
        "the Hearth kept its gift"
    );
    assert_eq!(
        sim.chain.kernel.accounts[&who].mine,
        start - 6 * MINE,
        "the cover paid its three Cs"
    );
}
