//! Item 22 of `docs/build/HANDOFF.md` section 7: the house layer's leaf and snapshot encoding.
//!
//! - Every leaf type round-trips: a round (every stage and option), a shared round, a ladder
//!   cycle, totals, recent records, presence, an inbox, gifts, a hand, the ledger's four leaves,
//!   and the whole `Houses` snapshot.
//! - No decoder panics on any input: every `decode_*` is run over random bytes and over mutated
//!   and truncated valid leaves.
//! - The strike count's one-byte bound (the live3 review's F1, `REVIEW-LIVE3-DEVIN.md`): a strike
//!   list longer than 255 does not round-trip, so a game may publish at most that many lightning
//!   tables; `round::check` and `rules::lightning_ok` refuse more.

use mine_house::codec::Writer;
use mine_house::ledger::{self, CloseRow, Closes, EdgeDays, Extreme, GameLedger, Today};
use mine_house::round;
use mine_house::rules::{self, Game, Lightning};
use mine_house::state::{self, Joining, LadderCycle, Stage};
use mine_house::{Bet, Hand, Houses, Presence, Record, Round, Settled, Shared};
use mine_kernel::{AccountId, GameId, MINE};

fn account(n: u8) -> AccountId {
    AccountId([n; 32])
}

fn bet(kind: u64) -> Bet {
    Bet { kind, amount: MINE }
}

fn quote() -> mine_house::Quote {
    mine_house::Quote {
        stake: 2 * MINE,
        most_stake: 3 * MINE,
        max_profit: 5 * MINE,
        cost: 7,
        cost_frac: 9,
        long: true,
        feed: 11,
    }
}

fn round_with(stage: Stage) -> Round {
    Round {
        id: 42,
        account: account(1),
        game: GameId(100),
        bets: vec![bet(153), bet(5)],
        quote: quote(),
        stake: 2 * MINE,
        stage,
        height: 9,
        step: 3,
        shown: vec![1, 2, 3, 4],
        choice: Some(7),
        shared: Some(11),
        tx: [9; 32],
        settled: Some(Settled {
            outcome: vec![0xde, 0xad],
            returns: vec![MINE, 2 * MINE, 0],
        }),
        key: Some(account(2)),
        strike: vec![2, 10, 1],
        hand: Some(77),
    }
}

fn record() -> Record {
    Record {
        id: 42,
        tx: [9; 32],
        game: GameId(108),
        bets: vec![bet(1), bet(2)],
        returns: vec![0, MINE],
        outcome: vec![5, 6],
        edge: 3,
        paid: 4,
        queued: 5,
        height: 8,
        feed: 6,
        jackpot: 7,
        strike: vec![4, 25],
    }
}

fn hand() -> Hand {
    Hand {
        id: 5,
        account: account(3),
        game: GameId(102),
        began_ms: 1_000,
        began_height: 4,
        events: vec![3, 1, 4, 1, 5],
        rounds: vec![5, 6, 7],
        pending: Some((mine_table::SeedId { term: 1, view: 2 }, 3)),
        over: false,
        until_ms: Some(9_999),
    }
}

#[test]
fn every_round_leaf_round_trips() {
    let target = mine_table::SeedId { term: 4, view: 5 };
    let stages = [
        Stage::Seed { target },
        Stage::Settling,
        Stage::Broken,
        Stage::Choose {
            deadline_ms: u64::MAX,
        },
        Stage::Joining,
        Stage::Stepping,
    ];
    for stage in stages {
        let r = round_with(stage);
        assert_eq!(
            state::decode_round(&state::encode_round(&r)),
            Some(r.clone()),
            "{stage:?}"
        );
    }
    // Every option empty, the strike at the bound, no hand (a leaf of before hands).
    let mut r = round_with(Stage::Settling);
    r.choice = None;
    r.shared = None;
    r.settled = None;
    r.key = None;
    r.strike = Vec::new();
    r.hand = None;
    let bytes = state::encode_round(&r);
    assert_eq!(state::decode_round(&bytes), Some(r.clone()));
    // 255 strikes is the most a count byte holds.
    r.strike = vec![7; 255];
    assert_eq!(
        state::decode_round(&state::encode_round(&r)),
        Some(r.clone())
    );
}

#[test]
fn shared_rounds_cycles_and_small_leaves_round_trip() {
    for stage in [
        Joining::Open { until_ms: 5 },
        Joining::Seed {
            target: mine_table::SeedId { term: 1, view: 1 },
        },
        Joining::Climb {
            target: mine_table::SeedId { term: 2, view: 3 },
        },
        Joining::Ended { until_ms: 6 },
    ] {
        let s = Shared {
            id: 8,
            game: GameId(103),
            books: vec![8, 9, 10],
            exposure: 99,
            rung: 4,
            stage,
        };
        assert_eq!(state::decode_shared(&state::encode_shared(&s)), Some(s));
    }
    for cycle in [
        LadderCycle::Waiting,
        LadderCycle::Open {
            until_ms: 12,
            shared: Some(4),
        },
        LadderCycle::Open {
            until_ms: 12,
            shared: None,
        },
        LadderCycle::Climb { shared: 4 },
    ] {
        assert_eq!(
            state::decode_cycle(&state::encode_cycle(&cycle)),
            Some(cycle)
        );
    }
    let t = mine_house::Totals {
        rounds: 3,
        staked: 30,
        returned: 20,
        edge: 10,
    };
    assert_eq!(state::decode_totals(&state::encode_totals(&t)), Some(t));
    let p = Presence {
        game: GameId(101),
        accepted_ms: 1,
        accepted_height: 2,
        settled_height: 3,
        seen_ms: 4,
    };
    assert_eq!(state::decode_presence(&state::encode_presence(&p)), Some(p));
    let glows = vec![
        mine_house::Glow {
            from: account(1),
            game: GameId(100),
            height: 5,
        },
        mine_house::Glow {
            from: account(2),
            game: GameId(101),
            height: 6,
        },
    ];
    assert_eq!(
        state::decode_inbox(&state::encode_inbox(&glows)),
        Some(glows)
    );
    let g = mine_house::Gifts {
        count: 2,
        height: 7,
        seq: 8,
    };
    assert_eq!(state::decode_gifts(&state::encode_gifts(&g)), Some(g));
}

#[test]
fn records_and_hands_round_trip() {
    let records = vec![
        record(),
        Record {
            strike: Vec::new(),
            ..record()
        },
    ];
    assert_eq!(
        state::decode_records(&state::encode_records(&records)),
        Some(records)
    );
    for h in [
        hand(),
        Hand {
            pending: None,
            over: true,
            until_ms: None,
            ..hand()
        },
    ] {
        assert_eq!(state::decode_hand(&state::encode_hand(&h)), Some(h));
    }
}

#[test]
fn the_ledgers_leaves_round_trip() {
    let g = GameLedger {
        all: mine_house::Totals {
            rounds: 4,
            staked: 40,
            returned: 30,
            edge: 10,
        },
        day: 5,
        today: mine_house::Totals {
            rounds: 1,
            staked: 10,
            returned: 0,
            edge: 10,
        },
    };
    assert_eq!(ledger::decode_game(&ledger::encode_game(&g)), Some(g));
    let mut t = Today {
        day: 9,
        books: mine_house::Totals {
            rounds: 2,
            staked: 20,
            returned: 15,
            edge: 5,
        },
        won: 4,
        lost: 2,
        accounts: 3,
        bands: [0; ledger::BANDS],
        best: Extreme {
            amount: 6,
            game: 100,
        },
        worst: Extreme {
            amount: 8,
            game: 101,
        },
        equity: 99,
    };
    t.bands[0] = 1;
    t.bands[10] = 2;
    assert_eq!(ledger::decode_today(&ledger::encode_today(&t)), Some(t));
    let c = Closes {
        days: 2,
        books: mine_house::Totals {
            rounds: 5,
            staked: 50,
            returned: 40,
            edge: 10,
        },
        won: 5,
        lost: 1,
        holders: 2,
        house: 3,
        retained: 4,
        rows: vec![
            CloseRow {
                day: 1,
                books: mine_house::Totals {
                    rounds: 1,
                    staked: 10,
                    returned: 9,
                    edge: 1,
                },
                won: 1,
                lost: 0,
                players: 2,
                equity: 7,
                earnings: 8,
                house: 9,
                holders: 10,
                retained: 11,
                index: 12,
                eligible: 13,
            },
            CloseRow::default(),
        ],
    };
    assert_eq!(ledger::decode_closes(&ledger::encode_closes(&c)), Some(c));
    let e = EdgeDays {
        before: 30,
        days: vec![(3, 4), (9, 10)],
    };
    assert_eq!(
        ledger::decode_edge_days(&ledger::encode_edge_days(&e)),
        Some(e)
    );
    // The decode-side bounds: more rows or days than the leaf keeps is refused.
    let mut too_many = ledger::encode_closes(&Closes {
        rows: vec![CloseRow::default(); ledger::KEPT + 1],
        ..Closes::default()
    });
    assert_eq!(ledger::decode_closes(&too_many), None);
    too_many = ledger::encode_edge_days(&EdgeDays {
        days: vec![(1, 1); ledger::EDGE_DAYS + 1],
        ..EdgeDays::default()
    });
    assert_eq!(ledger::decode_edge_days(&too_many), None);
}

/// The `Houses` snapshot, section by section, as `Houses::encode` writes it.
fn snapshot() -> Vec<u8> {
    let mut w = Writer::default();
    // The globals leaf: next round, then the pools waiting for their final draw.
    let mut g = Writer::default();
    g.u64(77);
    g.u32(1);
    g.u32(200);
    g.u64(3);
    g.u64(4);
    w.bytes(&g.0);
    // Open rounds.
    let mut second = round_with(Stage::Choose { deadline_ms: 0 });
    second.id = 43;
    w.u32(2);
    for r in [
        round_with(Stage::Seed {
            target: mine_table::SeedId { term: 0, view: 1 },
        }),
        second,
    ] {
        w.bytes(&state::encode_round(&r));
    }
    // Shared rounds.
    w.u32(1);
    w.bytes(&state::encode_shared(&Shared {
        id: 8,
        game: GameId(103),
        books: vec![8],
        exposure: 1,
        rung: 0,
        stage: Joining::Open { until_ms: 5 },
    }));
    // Ladder cycles.
    w.u32(2);
    for (game, cycle) in [
        (GameId(103), LadderCycle::Waiting),
        (
            GameId(999),
            LadderCycle::Open {
                until_ms: 1,
                shared: None,
            },
        ),
    ] {
        w.u32(game.0);
        w.bytes(&state::encode_cycle(&cycle));
    }
    // Totals.
    w.u32(1);
    w.fixed(&account(1).0);
    w.u32(100);
    w.fixed(&state::encode_totals(&mine_house::Totals {
        rounds: 1,
        staked: 2,
        returned: 1,
        edge: 3,
    }));
    // Recent records.
    w.u32(1);
    w.fixed(&account(1).0);
    w.bytes(&state::encode_records(&[record()]));
    // Presence.
    w.u32(1);
    w.fixed(&account(1).0);
    w.bytes(&state::encode_presence(&Presence {
        game: GameId(100),
        accepted_ms: 1,
        accepted_height: 2,
        settled_height: 3,
        seen_ms: 4,
    }));
    // Inbox.
    w.u32(1);
    w.fixed(&account(1).0);
    w.bytes(&state::encode_inbox(&[mine_house::Glow {
        from: account(2),
        game: GameId(100),
        height: 5,
    }]));
    // Gifts.
    w.u32(1);
    w.fixed(&account(1).0);
    w.fixed(&account(2).0);
    w.bytes(&state::encode_gifts(&mine_house::Gifts {
        count: 1,
        height: 6,
        seq: 7,
    }));
    // The ledger: a game, today, the closes, an account's EDGE days.
    w.u32(1);
    w.u32(100);
    w.bytes(&ledger::encode_game(&GameLedger {
        all: mine_house::Totals {
            rounds: 4,
            staked: 40,
            returned: 30,
            edge: 10,
        },
        day: 5,
        today: mine_house::Totals::default(),
    }));
    w.bytes(&ledger::encode_today(&Today::default()));
    w.bytes(&ledger::encode_closes(&Closes::default()));
    w.u32(1);
    w.fixed(&account(9).0);
    w.bytes(&ledger::encode_edge_days(&EdgeDays {
        before: 1,
        days: vec![(2, 3)],
    }));
    // Open hands and finished hands.
    w.u32(1);
    w.bytes(&state::encode_hand(&hand()));
    w.u32(1);
    w.bytes(&state::encode_hand(&Hand {
        pending: None,
        over: true,
        until_ms: None,
        ..hand()
    }));
    w.0
}

#[test]
fn the_whole_snapshot_round_trips() {
    let bytes = snapshot();
    let h = Houses::decode(&bytes).expect("the crafted snapshot decodes");
    // Re-encoding the decoded state gives the same bytes, section for section.
    assert_eq!(h.encode(), bytes);
    let h2 = Houses::decode(&h.encode()).expect("and decodes again");
    assert_eq!(h2.encode(), bytes);
    // A snapshot with a byte too many is refused.
    let mut bad = bytes.clone();
    bad.push(0);
    assert!(Houses::decode(&bad).is_none());
    // And the leaves it holds are the ones written.
    assert!(h.round(42).is_some());
    assert!(h.round(43).is_some());
    assert!(h.shared(8).is_some());
    assert!(h.hand(5).is_some());
    assert!(h.last_hand(&account(3)).is_some());
    assert_eq!(h.totals(&account(1), GameId(100)).rounds, 1);
    assert_eq!(h.recent(&account(1)).len(), 1);
    assert!(h.presence(&account(1)).is_some());
    assert_eq!(h.inbox(&account(1)).len(), 1);
    assert_eq!(h.gifts(&account(1), &account(2)).count, 1);
}

/// A deterministic generator, so the fuzz below is the same every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutated(rng: &mut Rng, base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    match rng.below(4) {
        // Flip a few bytes.
        0 => {
            for _ in 0..1 + rng.below(4) {
                let i = rng.below(v.len().max(1));
                if i < v.len() {
                    v[i] = rng.next() as u8;
                }
            }
        }
        // Truncate.
        1 => v.truncate(rng.below(v.len() + 1)),
        // Extend with noise.
        2 => {
            for _ in 0..rng.below(24) {
                v.push(rng.next() as u8);
            }
        }
        // Splice a chunk out.
        _ => {
            if !v.is_empty() {
                let a = rng.below(v.len());
                let b = a + rng.below(v.len() - a);
                v.drain(a..b);
            }
        }
    }
    v
}

#[test]
fn no_decoder_panics_on_any_input() {
    let valid: Vec<Vec<u8>> = vec![
        state::encode_round(&round_with(Stage::Choose { deadline_ms: 1 })),
        state::encode_records(&[
            record(),
            Record {
                strike: Vec::new(),
                ..record()
            },
        ]),
        state::encode_shared(&Shared {
            id: 1,
            game: GameId(1),
            books: vec![1, 2],
            exposure: 3,
            rung: 4,
            stage: Joining::Ended { until_ms: 5 },
        }),
        state::encode_cycle(&LadderCycle::Climb { shared: 2 }),
        state::encode_totals(&mine_house::Totals::default()),
        state::encode_presence(&Presence::default()),
        state::encode_inbox(&[mine_house::Glow {
            from: account(1),
            game: GameId(1),
            height: 1,
        }]),
        state::encode_gifts(&mine_house::Gifts::default()),
        state::encode_hand(&hand()),
        ledger::encode_game(&GameLedger::default()),
        ledger::encode_today(&Today::default()),
        ledger::encode_closes(&Closes::default()),
        ledger::encode_edge_days(&EdgeDays::default()),
        snapshot(),
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..60_000 {
        let base = &valid[rng.below(valid.len())];
        let input = match rng.below(3) {
            0 => {
                // Pure noise.
                (0..rng.below(600))
                    .map(|_| rng.next() as u8)
                    .collect::<Vec<u8>>()
            }
            1 => mutated(&mut rng, base),
            _ => base.clone(),
        };
        // Every decoder, on every input: any panic fails the test.
        let _ = state::decode_round(&input);
        let _ = state::decode_records(&input);
        let _ = state::decode_shared(&input);
        let _ = state::decode_cycle(&input);
        let _ = state::decode_totals(&input);
        let _ = state::decode_presence(&input);
        let _ = state::decode_inbox(&input);
        let _ = state::decode_gifts(&input);
        let _ = state::decode_hand(&input);
        let _ = ledger::decode_game(&input);
        let _ = ledger::decode_today(&input);
        let _ = ledger::decode_closes(&input);
        let _ = ledger::decode_edge_days(&input);
        let _ = Houses::decode(&input);
        if i % 10_000 == 0 {
            // Keep the optimizer honest about `input` being used.
            std::hint::black_box(&input);
        }
    }
}

/// `Bolt`-shaped, but with more lightning tables than a strike count byte can hold: the leaf
/// cannot encode them (the live3 review's F1).
struct Broad;

/// 256 well-formed tables: one more than the 255 a `u8` count writes.
static BROAD_TEMPERS: [Lightning; 256] = [Lightning {
    chance: (1, 2),
    multiples: &[(2, 1)],
}; 256];

const BROAD: GameId = GameId(126);

impl Game for Broad {
    fn id(&self) -> GameId {
        BROAD
    }

    fn name(&self) -> &'static str {
        "broad"
    }

    fn catalogue(&self) -> Vec<mine_house::Entry> {
        vec![
            mine_house::Entry {
                kind: 0,
                label: "Struck low".into(),
                mnemonic: "low".into(),
                wager: "fixture",
                pays: 1,
                ratio: None,
                half_on_tie: false,
                edge: mine_edge_rules::law::Frac { num: 1, den: 50 },
                removable: false,
            },
            mine_house::Entry {
                kind: 1,
                label: "Calm low".into(),
                mnemonic: "clow".into(),
                wager: "fixture",
                pays: 1,
                ratio: None,
                half_on_tie: false,
                edge: mine_edge_rules::law::Frac { num: 1, den: 50 },
                removable: false,
            },
        ]
    }

    fn outcomes(&self) -> Vec<Vec<u8>> {
        (0..10).map(|d| vec![d]).collect()
    }

    fn draw(&self, draws: &mut mine_house::draw::Draws) -> Vec<u8> {
        vec![draws.int(10) as u8]
    }

    fn settle(&self, bets: &[Bet], outcome: &[u8]) -> Option<Vec<u128>> {
        let [d] = *outcome else { return None };
        if d > 9 {
            return None;
        }
        bets.iter()
            .map(|b| {
                Some(if d <= 4 {
                    b.amount.checked_mul(196)? / 100
                } else {
                    0
                })
            })
            .collect()
    }

    fn tempers(&self) -> &'static [Lightning] {
        &BROAD_TEMPERS
    }

    fn temper(&self, kind: u64) -> Option<usize> {
        (kind == 0).then_some(0)
    }
}

/// F1, demonstrated: a strike list of 256 does not survive its leaf — the count is one byte —
/// so the round (or record) is lost: `decode_round` returns `None`, and a snapshot holding it
/// fails `Houses::decode`. The bound is on the game's tables: `round::check` and
/// `rules::lightning_ok` refuse a game with more than 255.
#[test]
fn a_strike_list_past_one_byte_does_not_round_trip() {
    let mut r = round_with(Stage::Settling);
    r.strike = vec![2; 256];
    assert_eq!(state::decode_round(&state::encode_round(&r)), None);
    r.strike = vec![2; 255];
    assert_eq!(
        state::decode_round(&state::encode_round(&r)),
        Some(r.clone())
    );
    let rec = Record {
        strike: vec![3; 256],
        ..record()
    };
    assert_eq!(state::decode_records(&state::encode_records(&[rec])), None);
}

/// The fix: a book that would store more strikes than the leaf's count byte holds is refused,
/// and the game's lightning is refused outright.
#[test]
fn a_game_with_more_tempers_than_a_leaf_holds_is_refused() {
    assert_eq!(rules::lightning_ok(&Broad), Err("house/lightning"));
    // A bet under a table would give its round 256 strikes: refused.
    assert_eq!(round::check(&Broad, &[bet(0)]), Err("house/lightning"));
    assert_eq!(round::quote_by(&Broad, &[bet(0)]), Err("house/lightning"));
    // A calm-only book stores no strikes and still checks.
    assert!(round::check(&Broad, &[bet(1)]).is_ok());
}
