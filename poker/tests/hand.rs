//! The phase machine driven end to end through `Run` — the same engine the heat runs — with
//! real Bayer-Groth ZK shuffle proofs and real PoP/DLEQ proofs. Covers the full path to
//! showdown, a preflop fold, the all-in runout, the §8 withhold/forfeit/abort rows, replay
//! binding of the transcript, and malicious call rejection. Runs in both debug and `--release`
//! profiles with no `toy` feature.
mod common;
use common::{test_ctx, Driver, BUY_IN, ROUND_SEED};
use mine_core::{Action, GameModule, Json};
use mine_poker::rules::SEATS;
use mine_poker::tx::verify_transcript;
use mine_poker::{Cause, Phase, PokerHu};
use mine_poker_crypto::ctx::Hash;
use mine_poker_crypto::group;

fn ctx() -> mine_poker::Context {
    test_ctx()
}

fn secret_seed() -> Hash {
    [0x5e; 32]
}

/// Drive to the Holes token phase: keys, one opening, both shuffles.
fn through_shuffle(d: &mut Driver) {
    for seat in 0..2 {
        let a = d.key_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    assert_eq!(d.run.state.phase, Phase::Keys);
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Shuffle(0));
    let a = d.shuffle_action(0);
    assert!(d.apply(0, a).is_none());
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Shuffle(1));
    let a = d.shuffle_action(1);
    assert!(d.apply(1, a).is_none());
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Holes);
}

/// Drive through Holes into preflop.
fn to_preflop(d: &mut Driver) {
    through_shuffle(d);
    for seat in 0..2 {
        let a = d.token_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Street(0));
    // The hole tokens each seat posted are for the opponent's positions: the opponent decodes
    // them privately with its own x — the public `revealed` map stays empty (§5).
    assert_eq!(d.run.state.revealed.len(), 0);
}

/// Match each street's bets (call where owed, check where not), revealing each board phase,
/// to showdown and terminal.
fn to_showdown(d: &mut Driver) {
    let match_bets = |d: &mut Driver| {
        for _ in 0..6 {
            let (seat, owed) = match &d.run.state.bets {
                Some(r) => match r.to_act {
                    Some(seat) => (seat, r.to_call(seat)),
                    None => break,
                },
                None => break,
            };
            d.bet(seat, Action::new(if owed == 0 { "check" } else { "call" }));
        }
    };
    for street in 0..3 {
        match_bets(d);
        assert!(d.run.state.bets.as_ref().is_none_or(|r| r.closed()));
        d.advance();
        match d.run.state.phase {
            Phase::Board(_) => {
                for seat in 0..2 {
                    let a = d.token_action(seat);
                    assert!(d.apply(seat, a).is_none());
                }
                d.advance();
                assert_eq!(d.run.state.phase, Phase::Street(street + 1));
            }
            other => panic!("expected a board phase, got {other:?}"),
        }
    }
    // River bets match; board is fully revealed.
    match_bets(d);
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Showdown);
    assert_eq!(
        d.run.state.revealed.len(),
        5,
        "the five board cards are public"
    );
}

#[test]
fn a_full_hand_reaches_showdown_and_verifies() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    to_showdown(&mut d);
    // Both seats post their own holes' tokens at showdown.
    for seat in 0..2 {
        let a = d.token_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    d.advance();
    let t = d.run.state.terminal.clone().expect("the hand is terminal");
    assert_eq!(t.cause, Cause::Showdown);
    assert_eq!(
        t.settlement.gross[0] + t.settlement.gross[1],
        2 * BUY_IN,
        "the pool is conserved"
    );
    let cash = PokerHu.cash_out(&d.run.state).expect("cash_out");
    assert_eq!(cash.pot, t.settlement.pot);
    assert!(cash.gross.iter().sum::<u128>() == 2 * BUY_IN);
    // The transcript verifies to the same settlement.
    let log = d.heat_log();
    let tx = mine_poker::tx::Transcript::of(&log);
    let back = verify_transcript(&tx.encode()).expect("the transcript replays");
    assert_eq!(back, t);
}

#[test]
fn a_preflop_fold_settles_the_pot() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    // Button (seat to_act) folds facing the big blind.
    let button = d.run.state.bets.as_ref().unwrap().to_act.unwrap();
    d.bet(button, Action::new("fold"));
    assert!(d.run.state.terminal.is_some(), "a fold ends the hand now");
    let t = d.run.state.terminal.clone().unwrap();
    assert_eq!(t.cause, Cause::Fold);
    let winner = 1 - button;
    assert_eq!(t.settlement.pot_shares[winner], t.settlement.pot);
    assert_eq!(t.settlement.gross[0] + t.settlement.gross[1], 2 * BUY_IN);
    d.advance();
    assert!(d.run.over);
    // After terminal, no more actions land.
    assert!(d.run.apply(0, &Action::new("check"), 10).is_some());
}

#[test]
fn an_all_in_runs_the_board_out() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    let first = d.run.state.bets.as_ref().unwrap().to_act.unwrap();
    d.bet(first, Action::new("allin"));
    let other = 1 - first;
    // If the action passed, the other seat calls.
    if let Some(r) = &d.run.state.bets {
        if let Some(seat) = r.to_act {
            assert_eq!(seat, other);
            d.bet(seat, Action::new("call"));
        }
    }
    assert!(d.run.state.bets.as_ref().is_none_or(|r| r.closed()));
    d.advance();
    assert_eq!(
        d.run.state.phase,
        Phase::Runout,
        "an all-in skips the board phases"
    );
    // Both seats post the remaining board tokens.
    for seat in 0..2 {
        let a = d.token_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Showdown);
    assert_eq!(d.run.state.revealed.len(), 5);
    for seat in 0..2 {
        let a = d.token_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    d.advance();
    let t = d.run.state.terminal.clone().expect("terminal");
    assert_eq!(t.cause, Cause::Showdown);
    assert_eq!(t.settlement.gross[0] + t.settlement.gross[1], 2 * BUY_IN);
}

#[test]
fn a_raise_and_call_plays_through() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    let s = &d.run.state;
    let bb = s.bb;
    let button = s.bets.as_ref().unwrap().to_act.unwrap();
    // A raise under the minimum is refused; a legal raise-to is taken.
    let bad = Action::new("raise").with_str("amount", &(bb + 1).to_string());
    assert!(d.apply(button, bad).is_some());
    let good = Action::new("raise").with_str("amount", &(2 * bb).to_string());
    d.bet(button, good);
    let other = 1 - button;
    d.bet(other, Action::new("call"));
    assert!(d.run.state.bets.as_ref().unwrap().closed());
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Board(1));
}

#[test]
fn withheld_hole_tokens_forfeit() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    through_shuffle(&mut d);
    // Seat 0 posts, seat 1 stays silent: the close resolves the withhold.
    let a = d.token_action(0);
    assert!(d.apply(0, a).is_none());
    d.advance();
    let t = d
        .run
        .state
        .terminal
        .clone()
        .expect("a withhold ends the hand");
    assert_eq!(t.cause, Cause::Fold);
    assert_eq!(
        t.settlement.pot_shares[0], t.settlement.pot,
        "seat 0 takes it"
    );
    assert_eq!(t.settlement.gross[0] + t.settlement.gross[1], 2 * BUY_IN);
}

#[test]
fn both_silent_at_holes_is_a_dead_hand() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    through_shuffle(&mut d);
    d.advance();
    let t = d.run.state.terminal.clone().expect("a dead hand ends it");
    assert_eq!(t.cause, Cause::DeadHand);
    assert_eq!(t.settlement.pot, 0);
    assert_eq!(t.settlement.gross, [BUY_IN, BUY_IN]);
}

#[test]
fn no_keys_aborts_the_hand() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    d.advance();
    let t = d.run.state.terminal.clone().expect("an abort ends it");
    assert_eq!(t.cause, Cause::Abort);
    assert_eq!(t.settlement.pot, 0);
    assert_eq!(t.settlement.gross, [BUY_IN, BUY_IN]);
}

#[test]
fn missing_shuffle_aborts() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    for seat in 0..2 {
        let a = d.key_action(seat);
        assert!(d.apply(seat, a).is_none());
    }
    d.advance();
    // Seat 0's shuffle never lands.
    d.advance();
    let t = d.run.state.terminal.clone().expect("the abort lands");
    assert_eq!(t.cause, Cause::Abort);
    assert_eq!(t.settlement.gross, [BUY_IN, BUY_IN]);
}

#[test]
fn a_mucked_showdown_concedes() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    to_showdown(&mut d);
    d.apply(0, Action::new("muck"));
    let a = d.token_action(1);
    assert!(d.apply(1, a).is_none());
    let t = d.run.state.terminal.clone().expect("the muck concedes");
    assert_eq!(t.cause, Cause::Fold);
    assert_eq!(t.settlement.pot_shares[1], t.settlement.pot);
}

#[test]
fn transcript_binding_rejects_replays() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    to_preflop(&mut d);
    let button = d.run.state.bets.as_ref().unwrap().to_act.unwrap();
    d.bet(button, Action::new("fold"));
    d.advance();
    assert!(d.run.over);
    let tx = mine_poker::tx::Transcript::of(&d.heat_log());
    let bytes = tx.encode();
    let good = verify_transcript(&bytes).expect("the real transcript verifies");
    assert_eq!(good.cause, Cause::Fold);

    // Noncanonical text.
    assert!(verify_transcript(b"not json").is_err());
    assert!(verify_transcript(&bytes[..bytes.len() - 2]).is_err());
    // An action moved to another phase's list refuses replay (the log's phase tags are bound
    // into the canonical text, so splice two action objects' order instead).
    let mut l = d.heat_log();
    l.actions.swap(0, 1);
    let bad = mine_poker::tx::Transcript::of(&l);
    assert!(
        verify_transcript(&bad.encode()).is_err(),
        "reordered actions refuse"
    );
    // A missing round seed.
    let mut l = d.heat_log();
    l.rounds = vec![None];
    let bad = mine_poker::tx::Transcript::of(&l);
    assert!(
        verify_transcript(&bad.encode()).is_err(),
        "a missing seed refuses"
    );
    // An extra unused seed.
    let mut l = d.heat_log();
    l.rounds = vec![Some(ROUND_SEED), Some([8u8; 32])];
    let bad = mine_poker::tx::Transcript::of(&l);
    assert!(
        verify_transcript(&bad.encode()).is_err(),
        "an unused seed refuses"
    );
    // A transcript for another game id.
    let mut l = d.heat_log();
    l.config.game = "other-game".to_string();
    let bad = mine_poker::tx::Transcript::of(&l);
    assert!(
        verify_transcript(&bad.encode()).is_err(),
        "another game refuses"
    );
    // A context moved to another hand: proofs bound to the old h0 refuse.
    let mut l = d.heat_log();
    let Json::Obj(c) = &mut l.config.options else {
        unreachable!()
    };
    let Json::Obj(ctxj) = c.get_mut("ctx").unwrap() else {
        unreachable!()
    };
    ctxj.insert("hand".into(), Json::Int(43));
    let bad = mine_poker::tx::Transcript::of(&l);
    assert!(
        verify_transcript(&bad.encode()).is_err(),
        "another hand's ctx refuses"
    );
}

#[test]
fn malicious_calls_refuse() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    // A key for the wrong seat's PoP, a bad hex field, a duplicated call.
    let wrong = d.key_action(0);
    assert!(d.apply(0, wrong).is_none());
    assert!(
        d.apply(0, d.key_action(0)).is_some(),
        "a second key post refuses"
    );
    // A pop bound to another hash.
    let (x, y) = mine_poker_crypto::key::share_from_seed(&[0x5e; 32], 0);
    let pop = mine_poker_crypto::key::prove_pop(&[0xff; 32], 0, &x);
    let bad = Action::new("key")
        .with_str("pub", &mine_core::hex(&group::point_encode(&y)))
        .with_str(
            "pop",
            &mine_core::hex(&mine_poker_crypto::key::pop_encode(&pop)),
        );
    assert!(d.apply(1, bad).is_some(), "a pop for another hand refuses");
    // A shuffle before its phase.
    assert!(d.apply(1, Action::new("shuffle")).is_some());
    // A token before a deck exists.
    assert!(d.apply(1, Action::new("token")).is_some());
    // A call over the size bound.
    let big = Action::new("key").with_str("pub", &"ab".repeat(40_000));
    assert!(d.apply(1, big).is_some(), "an over-bound call refuses");
    // An action from a seat with no seat (run.apply guards seat < seats).
    assert!(d.run.apply(SEATS, &Action::new("key"), 10).is_some());
}

#[test]
fn colluding_opposite_keys_reject_before_writing_infinity() {
    let mut d = Driver::new(&ctx(), &secret_seed());
    // Seat 0 posts its honest key share and PoP.
    let a0 = d.key_action(0);
    assert!(d.apply(0, a0).is_none());

    // Seat 1 colludes with opposite secret x1 = -x0 (yielding valid PoP but joint = Y0 + Y1 = O).
    let x1_neg = group::scalar_neg(&d.clients[0].x);
    let y1_neg = group::mul(&group::generator(), &x1_neg);
    assert!(
        group::is_zero(&group::add(&d.clients[0].y, &y1_neg)),
        "colluding shares sum to the point at infinity"
    );
    let pop1_neg = mine_poker_crypto::key::prove_pop(&d.h0, 1, &x1_neg);
    assert!(
        mine_poker_crypto::key::verify_pop(&d.h0, 1, &y1_neg, &pop1_neg).is_ok(),
        "opposite key has a valid PoP on its own"
    );
    let bad_key = Action::new("key")
        .with_str("pub", &mine_core::hex(&group::point_encode(&y1_neg)))
        .with_str(
            "pop",
            &mine_core::hex(&mine_poker_crypto::key::pop_encode(&pop1_neg)),
        );
    assert!(
        d.apply(1, bad_key).is_some(),
        "apply_key must reject colluding opposite shares that sum to infinity"
    );

    // State was not mutated with infinity and state_json still round-trips cleanly.
    assert!(d.run.state.pubs[1].is_none());
    assert!(d.run.state.joint.is_none());
    let leaf = PokerHu.state_json(&d.run.state);
    assert!(
        mine_poker::state_from_json(&leaf).is_some(),
        "state_json must remain valid without infinity"
    );

    // An honest key from seat 1 still lands cleanly afterwards, and a duplicate shuffle is refused.
    let a1 = d.key_action(1);
    assert!(d.apply(1, a1).is_none());
    d.advance();
    assert_eq!(d.run.state.phase, Phase::Shuffle(0));
    let sh0 = d.shuffle_action(0);
    assert!(d.apply(0, sh0.clone()).is_none());
    assert!(
        d.apply(0, sh0).is_some(),
        "a duplicate shuffle in the same phase must be refused"
    );
}
