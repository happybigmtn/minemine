//! The house's ledger for its owners through the node (`docs/build/HOUSE-API.md`, section 7B):
//! each game's books, the day across every game (books, won and paid, accounts and the bands of
//! their net results, the largest win and loss) and the closes, each counted from the kernel's own
//! settlements and closes, under the root, read back through a snapshot.
use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::{dt, DRAGON_TIGER, ROULETTE};
use mine_house::ledger::{band, decode_closes, decode_edge_days, decode_game, decode_today, BANDS};
use mine_house::{Bet, HouseBet};
use mine_kernel::{AccountId, GameId, MINE};
use mine_node::{
    exec::Outcome,
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

const HOUR_MS: u64 = 10_000;

fn sim() -> Sim {
    mine_node::local::tune(Tuning {
        hour_ms: Some(HOUR_MS),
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

fn until_settled(sim: &mut Sim) {
    for _ in 0..5 {
        if sim.chain.houses.rounds().count() == 0 {
            return;
        }
        sim.block(200, vec![]);
    }
    assert_eq!(sim.chain.houses.rounds().count(), 0, "the round settled");
}

fn proven(sim: &Sim, key: &[u8]) -> Vec<u8> {
    sim.chain
        .prove(&mine_node::exec::house_key(key))
        .0
        .expect("the leaf is under the root")
}

#[test]
fn the_ledger_counts_every_settlement_and_close_from_the_kernel() {
    let mut sim = sim();
    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let who: Vec<AccountId> = keys.iter().map(account).collect();
    // Before any book: today and the closes exist, empty.
    let today = decode_today(&proven(&sim, mine_house::ledger::TODAY_KEY)).unwrap();
    assert_eq!((today.books.rounds, today.accounts), (0, 0));
    // Rounds of Roulette and Dragon Tiger by four players, a few blocks.
    for round in 0..3u128 {
        let txs = sim.sign(vec![
            (&keys[0], book(ROULETTE, &[(153, (round + 1) * MINE)])),
            (&keys[1], book(ROULETTE, &[(17, MINE)])),
            (&keys[2], book(DRAGON_TIGER, &[(dt::DRAGON, 2 * MINE)])),
            (
                &keys[3],
                book(DRAGON_TIGER, &[(dt::TIE, MINE), (dt::TIGER, MINE)]),
            ),
        ]);
        ok(&sim.block(200, txs));
        until_settled(&mut sim);
    }
    let k = &sim.chain.kernel;
    let day = k.day;
    let l = sim.chain.houses.ledger();
    let t = *l.today();
    assert_eq!(t.day, day);
    assert_eq!(t.books.rounds, 12);
    // Won and paid are the kernel's own day sums.
    assert_eq!((t.won, t.lost), (k.house.day_won, k.house.day_lost));
    assert_eq!(t.equity, mine_kernel::house::equity(k));
    // Each account in the band of its own casino day, counted once.
    assert_eq!(t.accounts, 4);
    let mut bands = [0u32; BANDS];
    let (mut staked, mut returned) = (0, 0);
    for w in &who {
        let d = mine_kernel::hearth::today(k, w);
        bands[band(d.staked, d.returned)] += 1;
        staked += d.staked;
        returned += d.returned;
    }
    assert_eq!(t.bands, bands);
    assert_eq!((t.books.staked, t.books.returned), (staked, returned));
    // The games sum to the day, and the EDGE to what the kernel issued.
    let r = l.game(ROULETTE, day);
    let d = l.game(DRAGON_TIGER, day);
    assert_eq!(r.today.rounds + d.today.rounds, 12);
    assert_eq!(r.today.staked, 9 * MINE);
    assert_eq!(d.today.staked, 12 * MINE);
    assert_eq!(r.today.edge + d.today.edge, t.books.edge);
    assert_eq!(t.books.edge, k.house.issued);
    assert_eq!(r.all, r.today);
    // The largest win and loss are single books.
    assert!(t.best.amount <= 35 * MINE && t.worst.amount <= 3 * MINE);
    // Under the root, as held.
    assert_eq!(
        decode_today(&proven(&sim, mine_house::ledger::TODAY_KEY)),
        Some(t)
    );
    assert_eq!(
        decode_game(&proven(&sim, &mine_house::ledger::game_key(ROULETTE))),
        Some(r)
    );
    // A snapshot keeps the ledger and the root.
    let back = sim
        .chain
        .restore(&sim.chain.state_bytes())
        .expect("restores");
    assert_eq!(back.root(), sim.chain.root());
    assert_eq!(back.houses.ledger(), sim.chain.houses.ledger());

    // The day closes: it becomes a row, with the kernel's close of it.
    let (won, lost) = (t.won, t.lost);
    let committed = sim.chain.kernel.house.committed;
    let day_ms = sim.chain.kernel.params.day_epochs * sim.chain.kernel.params.epoch_ms;
    sim.block(day_ms, vec![]);
    let k = &sim.chain.kernel;
    let l = sim.chain.houses.ledger();
    assert_eq!(l.today().day, day + 1);
    assert_eq!(l.today().books.rounds, 0);
    assert_eq!(l.today().accounts, 0);
    let c = l.closes();
    assert_eq!(c.rows.len(), 1);
    let row = c.rows[0];
    assert_eq!(
        (row.day, row.won, row.lost, row.players),
        (day, won, lost, 4)
    );
    assert_eq!(row.books.rounds, 12);
    assert_eq!(row.earnings, won.saturating_sub(lost));
    assert_eq!(row.holders, k.house.committed - committed);
    assert!(row.house + row.holders + row.retained <= row.earnings);
    assert_eq!(row.index, k.house_closes[&day]);
    assert_eq!((c.days, c.won, c.lost), (1, won, lost));
    // A game's day counts as nothing on the next.
    assert_eq!(l.game(ROULETTE, day + 1).today.rounds, 0);
    assert_eq!(l.game(ROULETTE, day + 1).all.rounds, 6);
    assert_eq!(
        decode_closes(&proven(&sim, mine_house::ledger::CLOSES_KEY)).as_ref(),
        Some(c)
    );
    // Each account's EDGE by day gives its EDGE at the close: what became eligible there.
    for w in &who {
        let e = l.edge_days(w).expect("its books earned EDGE");
        // EDGE earned on a day shares from the close of the day after.
        assert_eq!(
            e.before_day(day),
            mine_kernel::house::edge_of(k, w).eligible
        );
        assert_eq!(
            decode_edge_days(&proven(&sim, &mine_house::ledger::edge_key(w))).as_ref(),
            Some(e)
        );
    }
    assert_eq!(row.eligible, k.house.supply);
    // Days with no book add no row.
    let day_ms = sim.chain.kernel.params.day_epochs * sim.chain.kernel.params.epoch_ms;
    sim.block(day_ms, vec![]);
    let l = sim.chain.houses.ledger();
    assert_eq!(l.closes().rows.len(), 1);
    for w in &who {
        let e = l.edge_days(w).unwrap();
        assert!(e.before_day(day + 1) > 0);
        assert_eq!(
            e.before_day(day + 1),
            mine_kernel::house::edge_of(&sim.chain.kernel, w).eligible
        );
    }
}
