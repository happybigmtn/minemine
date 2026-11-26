//! The money path review of 2026-11-15 (`docs/build/CASINO-GRILL.md`, "the house's money path")
//! through the node: the reviewer's reproductions (`review-a`, `chain/node/tests/review_a.rs`)
//! turned into regression tests of the fixes, the kernel's invariants checked in release, and
//! lightning played through the node with the test-only fixture `Bolt`
//! (`chain/house/tests/support/bolt.rs`).

#[path = "../../house/tests/support/bolt.rs"]
mod bolt;
mod common;

use commonware_cryptography::{ed25519, Signer as _};
use mine_house::games::craps::{k, IDLE_MS};
use mine_house::games::{dragon_tiger::DragonTiger, roulette::Roulette, Registry, CRAPS};
use mine_house::{Bet, HouseAct, HouseBet, Houses, Stage};
use mine_kernel::{AccountId, GameId, MINE};
use mine_node::{
    local::{Local, Tuning},
    sim::Sim,
    types::{key_of, Call},
};

fn local() -> Local {
    mine_node::local::tune(Tuning {
        hour_ms: Some(10_000),
        house_mine: Some(35_000_000),
        ..Tuning::default()
    });
    Local {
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
    }
}

fn sim(check_root: bool) -> Sim {
    let local = local();
    let mut genesis = local.genesis();
    common::prefund_players(&local, &mut genesis);
    let mut sim = Sim::on(local, genesis.build().expect("the genesis builds"));
    sim.check_root = check_root;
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

/// Finding 1 through the node: a Come alone is drawn, credited nothing, and once its round has
/// waited `IDLE_MS` the timeout takes it down. The round settles at its stake with no EDGE, its
/// worst case is no longer reserved, and the casino's hour count it took is given back (finding
/// 2), all within the minute, not "for as long as its player likes".
#[test]
fn a_come_alone_comes_down_by_itself_and_gives_its_exposure_and_hour_back() {
    let local = local();
    let mut genesis = local.genesis();
    common::prefund_players(&local, &mut genesis);
    // Keep the timeout in its acceptance hour so this really checks the A2 refund.
    genesis.params.house.hour_ms = 60_000;
    genesis.params.epoch_ms = 60_000;
    genesis.params.genesis_ms = local.start_ms - 5 * genesis.params.epoch_ms;
    let chain = genesis.build().expect("the longer-hour genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let opened_hour = mine_kernel::house::hour_at(
        sim.chain.kernel.params.genesis_ms,
        sim.chain.kernel.params.house.hour_ms,
        sim.time_ms,
    );
    let player = sim.local.player_key(0);
    let who = account(&player);
    let stake = 600 * MINE;
    let before = sim.chain.kernel.accounts[&who].mine;
    let open_before = sim.chain.kernel.house.open_profit;
    let hour_before = sim.chain.kernel.house.hour_profit;
    let txs = sim.sign(vec![(&player, book(CRAPS, &[(k::COME, stake)]))]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let id = sim.chain.kernel.house.next_round - 1;
    assert_eq!(sim.chain.kernel.house.hour_profit, hour_before + 3 * stake);
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    let r = sim.chain.houses.round(id).expect("open");
    let Stage::Choose { deadline_ms } = r.stage else {
        panic!("{:?}", r.stage)
    };
    assert!(
        deadline_ms <= sim.time_ms + IDLE_MS,
        "a short deadline, not none"
    );
    assert!(sim.chain.kernel.house_rounds[&id].decided);
    // Half a minute on: it is taken down and settled, nothing lost and nothing earned.
    sim.block(IDLE_MS, vec![]);
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    assert!(sim.chain.houses.round(id).is_none(), "settled");
    assert!(!sim.chain.kernel.house_rounds.contains_key(&id));
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before);
    assert_eq!(sim.chain.kernel.house.open_profit, open_before);
    assert!(sim.chain.kernel.house_edge.get(&who).is_none());
    let rec = &sim.chain.houses.settled_records(&who)[0];
    assert_eq!((rec.id, rec.returns.clone()), (id, vec![stake]));
    let state = &sim.chain.kernel;
    assert_eq!(
        mine_kernel::house::hour_at(
            state.params.genesis_ms,
            state.params.house.hour_ms,
            state.time_ms
        ),
        opened_hour,
        "the fixture must exercise a same-hour refund",
    );
    assert_eq!(state.house.hour_profit, hour_before);
    assert_eq!(
        state
            .house_tables
            .get(&CRAPS)
            .map_or(0, |table| table.hour_profit),
        0,
    );
}

/// An old book returns no A2 to a later hour: the new hour keeps its own book's reservation.
#[test]
fn an_old_hours_come_refund_does_not_release_a_new_books_risk() {
    let local = local();
    let mut genesis = local.genesis();
    common::prefund_players(&local, &mut genesis);
    genesis.params.house.hour_ms = 10_000;
    genesis.params.epoch_ms = 10_000;
    genesis.params.genesis_ms = local.start_ms - 5 * genesis.params.epoch_ms;
    let chain = genesis.build().expect("the shorter-hour genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let old_player = sim.local.player_key(0);
    let new_player = sim.local.player_key(1);
    let old_who = account(&old_player);
    let new_who = account(&new_player);
    let stake = 600 * MINE;
    let old_before = sim.chain.kernel.accounts[&old_who].mine;
    let new_before = sim.chain.kernel.accounts[&new_who].mine;
    let open_before = sim.chain.kernel.house.open_profit;
    let txs = sim.sign(vec![(&old_player, book(CRAPS, &[(k::COME, stake)]))]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let old_id = sim.chain.kernel.house.next_round - 1;
    let old_hour = sim.chain.kernel.house.hour;
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    let old_round = sim.chain.houses.round(old_id).expect("old Come is open");
    let Stage::Choose { deadline_ms } = old_round.stage else {
        panic!("{:?}", old_round.stage)
    };
    assert!(
        deadline_ms > sim.time_ms + 1 && deadline_ms <= sim.time_ms + IDLE_MS,
        "old Come must have a future bounded deadline",
    );
    let before_deadline = deadline_ms - 1;
    let txs = sim.sign(vec![(&new_player, book(CRAPS, &[(k::COME, stake)]))]);
    let out = sim.block(before_deadline - sim.time_ms, txs);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let new_id = sim.chain.kernel.house.next_round - 1;
    let state = &sim.chain.kernel;
    let new_hour = mine_kernel::house::hour_at(
        state.params.genesis_ms,
        state.params.house.hour_ms,
        state.time_ms,
    );
    assert!(
        new_hour > old_hour,
        "the second book must be in a later hour"
    );
    assert_eq!(state.house.hour, new_hour);
    assert_eq!(state.house.hour_profit, 3 * stake);
    assert!(state.house_rounds.contains_key(&old_id));
    assert!(state.house_rounds.contains_key(&new_id));
    assert_eq!(state.house.open_profit, open_before + 6 * stake);
    sim.block(1, vec![]);
    for _ in 0..4 {
        sim.block(200, vec![]);
    }
    let state = &sim.chain.kernel;
    assert_eq!(
        mine_kernel::house::hour_at(
            state.params.genesis_ms,
            state.params.house.hour_ms,
            state.time_ms
        ),
        new_hour,
        "the old refund must be observed in the new book's hour",
    );
    assert!(sim.chain.houses.round(old_id).is_none());
    assert!(!state.house_rounds.contains_key(&old_id));
    assert!(sim.chain.houses.round(new_id).is_some());
    assert!(state.house_rounds.contains_key(&new_id));
    assert_eq!(state.accounts[&old_who].mine, old_before);
    assert_eq!(state.accounts[&new_who].mine, new_before - stake);
    assert_eq!(state.house.open_profit, open_before + 3 * stake);
    assert_eq!(state.house.hour, new_hour);
    assert_eq!(state.house.hour_profit, 3 * stake);
    let table = state
        .house_tables
        .get(&CRAPS)
        .expect("the new book still reserves the table");
    assert_eq!(table.hour, new_hour);
    assert_eq!(table.hour_profit, 3 * stake);
    assert_eq!(table.open, 3 * stake);
    assert!(state.house_edge.get(&old_who).is_none());
    let rec = &sim.chain.houses.settled_records(&old_who)[0];
    assert_eq!((rec.id, rec.returns.clone()), (old_id, vec![stake]));
}

/// Finding 1, the block cost: a Ridge round that only waits for its player (its bets all working)
/// is parked with no deadline and not replayed every block.
#[test]
fn a_ridge_round_that_waits_for_its_player_has_no_deadline() {
    let mut sim = sim(false);
    let player = sim.local.player_key(0);
    for _ in 0..40 {
        let txs = sim.sign(vec![(&player, book(CRAPS, &[(k::PASS, MINE)]))]);
        assert!(sim.block(200, txs).receipts[0].ok);
        let id = sim.chain.kernel.house.next_round - 1;
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        let Some(r) = sim.chain.houses.round(id) else {
            continue;
        };
        if let Stage::Choose { deadline_ms } = r.stage {
            let t = mine_house::games::craps::replay(
                &[Bet {
                    kind: k::PASS,
                    amount: MINE,
                }],
                &r.shown,
            )
            .unwrap();
            if !t.done() {
                assert_eq!(
                    deadline_ms,
                    u64::MAX,
                    "a point is on: it waits for the roll"
                );
                return;
            }
        }
    }
    panic!("no point in forty come-outs");
}

/// Finding 4: a choice the kernel drops (a Span DOUBLE the player's MINE could not cover) spends
/// its step, so the very same signed bytes are refused when landed again later, and the player's
/// own choice, at the next step, is the one carried out.
#[test]
fn a_dropped_span_double_cannot_be_replayed_later() {
    use mine_house::games::span::{self, Phase, DECLINE, DOUBLE, MAIN, STAND};
    use mine_house::games::SPAN;
    use mine_kernel::{Asset, TxBody};
    let mut sim = sim(true);
    let player = sim.local.player_key(0);
    let friend = sim.local.player_key(1);
    let who = account(&player);
    for _attempt in 0..40 {
        let have = sim.chain.kernel.accounts[&who].mine;
        let unit = (have / 2 / MINE + 1) * MINE;
        let bets = [Bet {
            kind: MAIN,
            amount: unit,
        }];
        let txs = sim.sign(vec![(&player, book(SPAN, &[(MAIN, unit)]))]);
        assert!(sim.block(200, txs).receipts[0].ok);
        let id = sim.chain.kernel.house.next_round - 1;
        let mut at = None;
        for _ in 0..12 {
            let Some(r) = sim.chain.houses.round(id) else {
                break;
            };
            if matches!(r.stage, Stage::Choose { .. }) {
                let t = span::replay(&bets, &r.shown).unwrap();
                match t.phase {
                    Phase::Insurance => {
                        let txs = sim.sign(vec![(&player, act(id, r.step, DECLINE))]);
                        sim.block(200, txs);
                        continue;
                    }
                    Phase::Player if t.allows(DOUBLE).is_ok() => {
                        at = Some(r.step);
                        break;
                    }
                    _ => {}
                }
            }
            sim.block(200, vec![]);
        }
        let Some(step) = at else {
            for _ in 0..80 {
                let Some(r) = sim.chain.houses.round(id) else {
                    break;
                };
                if matches!(r.stage, Stage::Choose { .. }) {
                    let txs = sim.sign(vec![(&player, act(id, r.step, STAND))]);
                    sim.block(200, txs);
                } else {
                    sim.block(200, vec![]);
                }
            }
            continue;
        };
        let double = sim.sign(vec![(&player, act(id, step, DOUBLE))]);
        let first = sim.block(200, double.clone());
        assert!(
            first.receipts[0].ok,
            "the dropped double is reported carried out"
        );
        let r = sim.chain.houses.round(id).unwrap();
        assert!(matches!(r.stage, Stage::Choose { .. }), "{:?}", r.stage);
        assert_eq!(r.step, step + 1, "the dropped choice spent its step");
        assert_eq!(
            sim.chain.kernel.house_rounds[&id].stake, unit,
            "nothing raised"
        );
        let gift = sim.sign(vec![(
            &friend,
            Call::Kernel(TxBody::Transfer {
                to: who,
                asset: Asset::Mine,
                amount: unit,
                tag: 0,
            }),
        )]);
        assert!(sim.block(200, gift).receipts[0].ok);
        // Someone lands the old signed DOUBLE in the same block as the player's STAND.
        let stand = sim.sign(vec![(&player, act(id, step + 1, STAND))]);
        let mut txs = double.clone();
        txs.extend(stand);
        let out = sim.block(200, txs);
        assert!(!out.receipts[0].ok, "the replay is refused");
        assert_eq!(out.receipts[0].why, "house/not-now");
        assert!(
            out.receipts[1].ok,
            "the player's own choice: {}",
            out.receipts[1].why
        );
        assert_eq!(
            sim.chain.kernel.house_rounds[&id].stake, unit,
            "nothing raised"
        );
        return;
    }
    panic!("no round reached a double in forty tries");
}

/// Finding 5: a session key may no longer raise a round its owner opened. A raise by another key
/// is refused (`house/not-your-key`); the owner's own key may, and a key that opened the round
/// may (its day counted the round's most stake when the book landed).
#[test]
fn a_session_key_cannot_raise_a_round_it_did_not_open() {
    use mine_house::games::craps::{self, ODDS};
    use mine_kernel::{keys::PLAY, Authority, KeyGrant, TxBody};
    use mine_node::types::Tx;
    let mut sim = sim(true);
    let owner = sim.local.player_key(0);
    let who = account(&owner);
    let session = ed25519::PrivateKey::from_seed(9_001);
    let skey = AccountId(key_of(&session.public_key()));
    let height = sim.chain.head.height;
    let grant = Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: skey,
            scope: PLAY,
            limit: 1_000 * MINE,
            tips: 0,
            expires: height + 5_000,
        },
    });
    let txs = sim.sign(vec![(&owner, grant)]);
    assert!(sim.block(200, txs).receipts[0].ok);
    let (mut refused, mut by_owner, mut by_opener) = (false, false, false);
    for n in 0..60 {
        // Even rounds: the owner opens; odd: the session key opens.
        let key_opens = n % 2 == 1;
        let bets = [Bet {
            kind: k::PASS,
            amount: 10 * MINE,
        }];
        let call = book(CRAPS, &[(k::PASS, 10 * MINE)]);
        let tx = if key_opens {
            let nonce = sim.chain.next_nonce(&who.0, Some(&skey.0), &call);
            let until = sim
                .chain
                .head
                .height
                .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
            Tx::sign_for_until(
                &sim.chain.config.chain_id,
                who.0,
                &session,
                nonce,
                until,
                call,
            )
        } else {
            sim.sign(vec![(&owner, call)]).remove(0)
        };
        assert!(sim.block(200, vec![tx]).receipts[0].ok);
        let id = sim.chain.kernel.house.next_round - 1;
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        let Some(r) = sim.chain.houses.round(id).cloned() else {
            continue;
        };
        let t = craps::replay(&bets, &r.shown).unwrap();
        if t.lamps[0].point.is_none() || t.done() {
            for _ in 0..4 {
                sim.block(200, vec![]);
            }
            continue;
        }
        let odds_by_key = Tx::sign_for(
            &sim.chain.config.chain_id,
            who.0,
            &session,
            0,
            act(id, r.step, ODDS),
        );
        let out = sim.block(200, vec![odds_by_key]);
        if key_opens {
            assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
            assert_eq!(sim.chain.kernel.house_rounds[&id].stake, 20 * MINE);
            by_opener = true;
        } else {
            assert!(!out.receipts[0].ok);
            assert_eq!(out.receipts[0].why, "house/not-your-key");
            assert_eq!(sim.chain.kernel.house_rounds[&id].stake, 10 * MINE);
            refused = true;
            // The owner's own signature may.
            let txs = sim.sign(vec![(&owner, act(id, r.step, ODDS))]);
            let out = sim.block(200, txs);
            assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
            assert_eq!(sim.chain.kernel.house_rounds[&id].stake, 20 * MINE);
            by_owner = true;
        }
        if refused && by_owner && by_opener {
            return;
        }
    }
    panic!("not every case came up: refused {refused}, owner {by_owner}, opener {by_opener}");
}

/// A sim whose session keys count their limits over a short day, with the session key
/// `session` of player 0 granted `limit` a day in the play scope.
fn keyed(limit: u128, day_blocks: u64) -> (Sim, ed25519::PrivateKey, ed25519::PrivateKey) {
    let local = local();
    let mut genesis = local.genesis();
    common::prefund_players(&local, &mut genesis);
    genesis.params.key_day_blocks = day_blocks;
    let chain = genesis.build().expect("the genesis builds");
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let owner = sim.local.player_key(0);
    let session = ed25519::PrivateKey::from_seed(9_002);
    let txs = sim.sign(vec![(&owner, grant(&sim, &session, limit))]);
    assert!(sim.block(200, txs).receipts[0].ok);
    (sim, owner, session)
}

/// The owner's grant of `session` in the play scope at `limit` a day.
fn grant(sim: &Sim, session: &ed25519::PrivateKey, limit: u128) -> Call {
    use mine_kernel::{keys::PLAY, Authority, KeyGrant, TxBody};
    Call::Kernel(TxBody::Authorise {
        by: Authority::AccountKey,
        grant: KeyGrant {
            key: AccountId(key_of(&session.public_key())),
            scope: PLAY,
            limit,
            tips: 0,
            expires: sim.chain.head.height + 5_000,
        },
    })
}

/// `call` signed by `session` for player 0, at the key's next nonce.
fn by_key(sim: &Sim, session: &ed25519::PrivateKey, call: Call) -> mine_node::types::Tx {
    let who = account(&sim.local.player_key(0));
    let skey = AccountId(key_of(&session.public_key()));
    let nonce = sim.chain.next_nonce(&who.0, Some(&skey.0), &call);
    if call.requires_until() {
        let until = sim
            .chain
            .head
            .height
            .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
        mine_node::types::Tx::sign_for_until(
            &sim.chain.config.chain_id,
            who.0,
            session,
            nonce,
            until,
            call,
        )
    } else {
        mine_node::types::Tx::sign_for(&sim.chain.config.chain_id, who.0, session, nonce, call)
    }
}

/// A PASS of 10 MINE the session key opened, played to a point: its round and the step its
/// ODDS would be taken at.
fn a_key_opened_point(sim: &mut Sim, session: &ed25519::PrivateKey) -> (u64, u32) {
    use mine_house::games::craps;
    let bets = [Bet {
        kind: k::PASS,
        amount: 10 * MINE,
    }];
    for _ in 0..60 {
        let tx = by_key(sim, session, book(CRAPS, &[(k::PASS, 10 * MINE)]));
        let out = sim.block(200, vec![tx]);
        assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
        let id = sim.chain.kernel.house.next_round - 1;
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
        let Some(r) = sim.chain.houses.round(id).cloned() else {
            continue;
        };
        let t = craps::replay(&bets, &r.shown).unwrap();
        if t.lamps[0].point.is_some() && !t.done() && matches!(r.stage, Stage::Choose { .. }) {
            return (id, r.step);
        }
        for _ in 0..4 {
            sim.block(200, vec![]);
        }
    }
    panic!("no point in sixty come-outs");
}

fn key_spent(sim: &Sim, session: &ed25519::PrivateKey) -> u128 {
    let who = account(&sim.local.player_key(0));
    let skey = AccountId(key_of(&session.public_key()));
    sim.chain.kernel.keys[&who].get(&skey).unwrap().spent
}

/// The chain digest's finding 1, the first probe: a session key opened a PASS book on one of its
/// days, then on the next spent its whole new day's limit on another book. Its ODDS on the old
/// book is new risk on the new day, and the new day has no room for it: it is refused, the stake
/// stays and the key's day stays at its limit. The owner's own signature still may.
#[test]
fn a_raise_by_the_key_that_opened_the_round_counts_against_its_day_now() {
    use mine_house::games::{craps::ODDS, ROULETTE};
    const DAY: u64 = 40;
    let (mut sim, owner, session) = keyed(100 * MINE, DAY);
    let (id, step) = a_key_opened_point(&mut sim, &session);
    // The next day of the key.
    let day = sim.chain.kernel.key_day();
    while sim.chain.kernel.key_day() == day || sim.chain.head.height % DAY > DAY - 6 {
        sim.block(200, vec![]);
    }
    assert!(matches!(
        sim.chain.houses.round(id).unwrap().stage,
        Stage::Choose { .. }
    ));
    // The whole of the new day on one even-money book, and the ODDS in the same block.
    let whole = by_key(&sim, &session, book(ROULETTE, &[(153, 95 * MINE)]));
    let out = sim.block(200, vec![whole]);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let spent = key_spent(&sim, &session);
    assert_eq!(spent, 95 * MINE, "the new day counts the new book");
    let odds = by_key(&sim, &session, act(id, step, ODDS));
    sim.block(200, vec![odds]);
    sim.block(200, vec![]);
    assert_eq!(
        sim.chain.kernel.house_rounds[&id].stake,
        10 * MINE,
        "the raise is refused"
    );
    assert_eq!(key_spent(&sim, &session), spent, "nothing more is counted");
    // The round still takes a choice: the owner's own signature, counted against no key.
    let r = sim.chain.houses.round(id).cloned().unwrap();
    assert!(matches!(r.stage, Stage::Choose { .. }));
    let txs = sim.sign(vec![(&owner, act(id, r.step, ODDS))]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    sim.block(200, vec![]);
    assert_eq!(sim.chain.kernel.house_rounds[&id].stake, 20 * MINE);
    assert_eq!(key_spent(&sim, &session), spent);
}

/// The chain digest's finding 1, the second probe: the owner lowers the opening key's limit to
/// zero while its PASS waits at a point. The key may then add nothing to it, on the same day.
#[test]
fn a_raise_by_the_opening_key_is_held_to_the_keys_terms_now() {
    use mine_house::games::craps::ODDS;
    let (mut sim, owner, session) = keyed(100 * MINE, 1_000_000);
    let (id, step) = a_key_opened_point(&mut sim, &session);
    let txs = sim.sign(vec![(&owner, grant(&sim, &session, 0))]);
    let out = sim.block(200, txs);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    let spent = key_spent(&sim, &session);
    let odds = by_key(&sim, &session, act(id, step, ODDS));
    sim.block(200, vec![odds]);
    sim.block(200, vec![]);
    assert_eq!(
        sim.chain.kernel.house_rounds[&id].stake,
        10 * MINE,
        "the raise is refused"
    );
    assert_eq!(key_spent(&sim, &session), spent);
}

/// A raise by the opening key within its day is taken and counted when it is made: the PASS
/// counts its stake at acceptance, the ODDS its own amount.
#[test]
fn a_raise_by_the_opening_key_within_its_day_is_taken_and_counted() {
    use mine_house::games::craps::ODDS;
    let (mut sim, _owner, session) = keyed(100 * MINE, 1_000_000);
    let before = key_spent(&sim, &session);
    let (id, step) = a_key_opened_point(&mut sim, &session);
    let opened = key_spent(&sim, &session);
    let odds = by_key(&sim, &session, act(id, step, ODDS));
    sim.block(200, vec![odds]);
    sim.block(200, vec![]);
    assert_eq!(sim.chain.kernel.house_rounds[&id].stake, 20 * MINE);
    assert_eq!(key_spent(&sim, &session), opened + 10 * MINE);
    assert!(opened > before);
}

/// The kernel's invariants (`check_house` among them) run in release through `Sim`: a state
/// whose open exposure is not its books' stops the next block.
#[test]
#[should_panic(expected = "kernel invariant broken")]
fn the_kernels_invariants_are_checked_in_release() {
    let mut sim = sim(false);
    sim.chain.kernel.house.open_profit += 1;
    sim.block(200, vec![]);
}

/// The same breach stops the block inside `Chain::execute` itself, not only through `Sim`'s
/// after-the-fact `check_state`: the simulation's own check is off here, so only the check
/// `execute` runs on every block can catch it. The kernel's own check runs only in debug builds,
/// so this is the release validators' only guard.
#[test]
#[should_panic(expected = "kernel invariant broken")]
fn execute_checks_the_kernel_invariants_in_release() {
    let mut sim = sim(false);
    sim.check_kernel = false;
    sim.chain.kernel.house.open_profit += 1;
    sim.block(200, vec![]);
}

static BOLTS: Registry = Registry(&[&Roulette, &DragonTiger, &bolt::Bolt]);

/// Lightning through the node: books of the fixture `Bolt` in blocks of four, every round's
/// strikes those drawn from its seed apart from the outcome, every return the struck rule's,
/// every balance moved by its record's net, every record carrying its strike, EDGE the book's C;
/// and at least one struck round paid at its multiple.
#[test]
fn lightning_through_the_node() {
    use bolt::{BOLT, HIGH_STORM, LOW_STRUCK, TEMPERS};
    let local = local();
    let mut genesis = local.genesis();
    genesis.params.house.games |= 1 << 24;
    let mut chain = genesis.build().expect("the genesis builds");
    chain.houses = Houses::with(BOLTS);
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let keys: Vec<_> = (0..4).map(|i| sim.local.player_key(i)).collect();
    let bets = [
        Bet {
            kind: LOW_STRUCK,
            amount: MINE,
        },
        Bet {
            kind: HIGH_STORM,
            amount: MINE,
        },
    ];
    let quote = mine_house::round::quote_by(&bolt::Bolt, &bets).unwrap();
    let (mut rounds, mut struck_wins) = (0, 0);
    for _ in 0..60 {
        let calls = keys
            .iter()
            .map(|k| (k, book(BOLT, &[(LOW_STRUCK, MINE), (HIGH_STORM, MINE)])))
            .collect();
        let txs = sim.sign(calls);
        let before: Vec<u128> = keys
            .iter()
            .map(|k| sim.chain.kernel.accounts[&account(k)].mine)
            .collect();
        let out = sim.block(200, txs);
        assert!(out.receipts.iter().all(|r| r.ok));
        let last = sim.chain.kernel.house.next_round;
        let ids: Vec<u64> = (last - 4..last).collect();
        // Each round waits for the seed of the next view: its strikes come from it.
        let targets: Vec<_> = ids
            .iter()
            .map(|id| match sim.chain.houses.round(*id).unwrap().stage {
                Stage::Seed { target } => target,
                s => panic!("{s:?}"),
            })
            .collect();
        for k in &ids {
            let q = sim.chain.kernel.house_rounds[k];
            assert_eq!(
                q.max_profit, quote.max_profit,
                "the struck worst case reserved"
            );
        }
        for _ in 0..3 {
            sim.block(200, vec![]);
        }
        for (i, key) in keys.iter().enumerate() {
            let who = account(key);
            let rec = sim.chain.houses.settled_records(&who)[0].clone();
            assert_eq!(rec.id, ids[i]);
            let seed = sim.chain.seeds[&targets[i]];
            let strikes = mine_house::draw::strikes(&seed, rec.id, &TEMPERS);
            assert_eq!(
                rec.strike, strikes,
                "the strike anyone works out from the seed"
            );
            let settled =
                mine_house::round::settle_struck(&bolt::Bolt, &bets, &rec.outcome, &strikes)
                    .unwrap();
            assert_eq!(rec.returns, settled.returns);
            let returned: u128 = rec.returns.iter().sum();
            assert_eq!(
                sim.chain.kernel.accounts[&who].mine,
                before[i] - 2 * MINE + returned
            );
            assert_eq!(
                rec.edge,
                quote.cost.min(mine_kernel::num::part(quote.stake, 99))
            );
            if strikes.iter().any(|m| *m > 1) && returned > 2 * MINE * 171 / 100 {
                struck_wins += 1;
            }
            rounds += 1;
        }
    }
    assert_eq!(rounds, 240);
    assert!(struck_wins > 0, "no struck win in 240 rounds");
}

/// MECHANICS section 8, "whether a session key may send hearthTake": it may. A take only brings
/// in what the account's own day allows, so `keys::price` asks for the play scope and counts
/// nothing against the key's day.
#[test]
fn a_session_key_with_the_play_scope_may_take_from_the_hearth() {
    use mine_kernel::{keys::PLAY, Authority, KeyGrant, TxBody};
    use mine_node::types::Tx;
    let mut sim = sim(false);
    let owner = sim.local.player_key(0);
    let giver = sim.local.player_key(1);
    let who = account(&owner);
    let session = ed25519::PrivateKey::from_seed(9_002);
    let skey = AccountId(key_of(&session.public_key()));
    let height = sim.chain.head.height;
    let txs = sim.sign(vec![
        (
            &owner,
            Call::Kernel(TxBody::Authorise {
                by: Authority::AccountKey,
                grant: KeyGrant {
                    key: skey,
                    scope: PLAY,
                    limit: MINE,
                    tips: 0,
                    expires: height + 5_000,
                },
            }),
        ),
        (
            &giver,
            Call::Kernel(TxBody::HearthGive { amount: 100 * MINE }),
        ),
    ]);
    assert!(sim.block(200, txs).receipts.iter().all(|r| r.ok));
    // Lose books at Spire until the day is down by more than its C.
    for _ in 0..40 {
        let txs = sim.sign(vec![(
            &owner,
            book(mine_house::games::ROULETTE, &[(0, 10 * MINE)]),
        )]);
        sim.block(200, txs);
        for _ in 0..3 {
            sim.block(200, vec![]);
        }
        if mine_kernel::hearth::due(&mine_kernel::hearth::today(&sim.chain.kernel, &who)) > 0 {
            break;
        }
    }
    let due = mine_kernel::hearth::due(&mine_kernel::hearth::today(&sim.chain.kernel, &who));
    assert!(due > 0);
    let before = sim.chain.kernel.accounts[&who].mine;
    let call = Call::Kernel(TxBody::HearthTake);
    let nonce = sim.chain.next_nonce(&who.0, Some(&skey.0), &call);
    let until = sim
        .chain
        .head
        .height
        .saturating_add(mine_node::types::MAX_TX_LIFE_BLOCKS);
    let tx = Tx::sign_for_until(
        &sim.chain.config.chain_id,
        who.0,
        &session,
        nonce,
        until,
        call,
    );
    let out = sim.block(200, vec![tx]);
    assert!(out.receipts[0].ok, "{}", out.receipts[0].why);
    assert_eq!(sim.chain.kernel.accounts[&who].mine, before + due);
}

/// The proofs and keys review: a signed transaction may carry the last height it may land at
/// (`types::UNTIL_MARK`), signed with the rest. The chain carries it up to that height and
/// refuses it after (`node/expired`) before its nonce counts, so the next transaction at the same
/// nonce lands; the mempool will not take it; its bytes round-trip; changing the height breaks
/// the signature; and a transaction without one is exactly as before.
#[test]
fn a_transaction_past_its_last_height_is_refused_and_spends_nothing() {
    use mine_kernel::{Asset, TxBody};
    use mine_node::types::Tx;
    let mut sim = sim(false);
    let from = sim.local.player_key(0);
    let to = account(&sim.local.player_key(1));
    let who = account(&from);
    let pay = |amount| {
        Call::Kernel(TxBody::Transfer {
            to,
            asset: Asset::Mine,
            amount,
            tag: 0,
        })
    };
    let id = sim.chain.config.chain_id;
    let next = sim.chain.head.height + 1;
    let nonce = sim.chain.kernel.accounts[&who].nonce;
    // Valid until the very block it lands in: carried.
    let tx = Tx::sign_until(&id, &from, nonce, next, pay(MINE));
    assert_eq!(Tx::decode(&tx.encode()), Some(tx.clone()), "it round-trips");
    assert!(tx.verify(&id, &sim.chain.config.wallet));
    let mut forged = tx.clone();
    forged.until = Some(next + 1_000);
    assert!(
        !forged.verify(&id, &sim.chain.config.wallet),
        "the height is signed"
    );
    let mut bare = tx.clone();
    bare.until = None;
    assert!(
        !bare.verify(&id, &sim.chain.config.wallet),
        "and cannot be dropped"
    );
    assert!(sim.block(200, vec![tx]).receipts[0].ok);
    // One whose last height has passed: refused, its nonce not spent, out of the mempool.
    let nonce = sim.chain.kernel.accounts[&who].nonce;
    let late = Tx::sign_until(&id, &from, nonce, sim.chain.head.height, pay(2 * MINE));
    assert_eq!(sim.chain.may_sign(&late), Err("node/expired".into()));
    let balance = sim.chain.kernel.accounts[&to].mine;
    let out = sim.block(200, vec![late]);
    assert!(!out.receipts[0].ok);
    assert_eq!(out.receipts[0].why, "node/expired");
    assert_eq!(
        sim.chain.kernel.accounts[&who].nonce, nonce,
        "its nonce is not spent"
    );
    assert_eq!(sim.chain.kernel.accounts[&to].mine, balance);
    // Under AUD-12, a bare money-moving transaction without UNTIL_MARK is refused before its nonce counts.
    let no_until = Tx::sign(&id, &from, nonce, pay(3 * MINE));
    assert_eq!(no_until.until, None);
    assert_eq!(
        sim.chain.may_sign(&no_until),
        Err("node/missing-until".into())
    );
    assert_eq!(sim.chain.carriable(&no_until), Err("node/missing-until"));
    let out = sim.block(200, vec![no_until]);
    assert_eq!(out.receipts[0].why, "node/missing-until");
    assert_eq!(sim.chain.kernel.accounts[&who].nonce, nonce);
    // An overly distant institutional `until > height + MAX_INSTITUTIONAL_TX_LIFE_BLOCKS` is also refused.
    let too_far_height =
        sim.chain.head.height + 1 + mine_node::types::MAX_INSTITUTIONAL_TX_LIFE_BLOCKS + 1;
    let too_far = Tx::sign_until(&id, &from, nonce, too_far_height, pay(3 * MINE));
    assert_eq!(
        sim.chain.may_sign(&too_far),
        Err("node/until-too-far".into())
    );
    assert_eq!(sim.chain.carriable(&too_far), Err("node/until-too-far"));
    let out = sim.block(200, vec![too_far]);
    assert_eq!(out.receipts[0].why, "node/until-too-far");
    assert_eq!(sim.chain.kernel.accounts[&who].nonce, nonce);
    // The page's next transaction at that nonce, with a bounded `until`, lands cleanly.
    let txs = sim.sign(vec![(&from, pay(3 * MINE))]);
    assert!(txs[0].until.is_some());
    assert!(sim.block(200, txs).receipts[0].ok);
    assert_eq!(sim.chain.kernel.accounts[&to].mine, balance + 3 * MINE);
    // A nonce-0 call, a session key's: the same expiry rule when `until` is set.
    let height = sim.chain.head.height;
    let act = Tx::sign_for_until(
        &id,
        who.0,
        &ed25519::PrivateKey::from_seed(77),
        0,
        height,
        act(0, 0, 0),
    );
    let out = sim.block(200, vec![act]);
    assert_eq!(out.receipts[0].why, "node/expired");
    // Non-money-moving calls (e.g. mining Claim / Answer, proof-relay presigned bundles, Play) do NOT require `until`.
    let claim = Tx::sign(
        &id,
        &from,
        0,
        Call::Claim {
            minute: 0,
            commitment: [0x11; 32],
        },
    );
    assert!(claim.until.is_none());
    assert!(claim.check_until(sim.chain.head.height + 1).is_ok());
    assert_eq!(sim.chain.may_sign(&claim), Ok(()));
}
