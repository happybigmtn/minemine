//! Every rule of mining by the minute and every refusal, one test each, on the state
//! machine the kernel calls.

mod common;

use common::*;
use draupnir_mining::claim::{Check, Claim};
use draupnir_mining::entropy::beacon;
use draupnir_mining::entropy::hash::tagged;
use draupnir_mining::lane::{LaneParams, LaneRefusal, Room};
use draupnir_mining::miner::HourWork;
use draupnir_mining::params::{Params, MINE};
use draupnir_mining::piece;
use draupnir_mining::state::{Effect, Mining, MiningError, Phase};

const ALL: [u8; 60] = {
    let mut a = [0u8; 60];
    let mut i = 0;
    while i < 60 {
        a[i] = i as u8;
        i += 1;
    }
    a
};

/// Hour 0 mined by three accounts, taken through to its crediting.
#[test]
fn an_hour_from_its_first_minute_to_its_crediting() {
    let mut w = World::new(params());
    let (a, b, c) = (account(1), account(2), account(3));
    w.run_to(59);
    assert_eq!(w.m.phase(0), Some(Phase::Open));
    // a did every minute, b the first thirty, c minute 0 only.
    let wa = w.mine(&a, 0, &ALL);
    let wb = w.mine(&b, 0, &ALL[..30]);
    let wc = w.mine(&c, 0, &[0]);
    // Nothing is known of the lot, and nothing can be checked, before the beacon.
    assert_eq!(w.m.lot_of(0, &a), None);
    // Hour 1 passes; claims for hour 0 close at the first block of hour 2.
    let e = w.run_to(119);
    assert!(e.is_empty(), "nothing closes or is credited during hour 1");
    let e = w.run_to(120);
    assert!(matches!(
        e[0],
        Effect::ClaimsClosed {
            hour: 0,
            claims: 3,
            ..
        }
    ));
    assert!(matches!(
        e[1],
        Effect::BeaconDue {
            hour: 0,
            squarings: BEACON,
            ..
        }
    ));
    assert_eq!(w.m.phase(0), Some(Phase::AwaitingBeacon));
    // The beacon lands two minutes in; the lots are drawn.
    w.run_to(122);
    w.land_beacon();
    assert_eq!(w.m.phase(0), Some(Phase::Proving));
    assert_eq!(w.m.lot_of(0, &a).unwrap().len(), 3);
    assert_eq!(
        w.m.lot_of(0, &c).unwrap(),
        vec![0],
        "fewer marked than checks: all are picked"
    );
    w.prove(&a, &wa).unwrap();
    w.prove(&b, &wb).unwrap();
    w.prove(&c, &wc).unwrap();
    // Credited at the close of hour 2, with no collect step.
    assert!(w.run_to(179).is_empty());
    w.run_to(180);
    let (credits, mined, treasury, voided) = w.credited(0).unwrap();
    let pool = 250 * MINE;
    // Minute 0 had three miners, minutes 1 to 29 two, minutes 30 to 59 one.
    let third = pool / 3;
    assert_eq!(w.credit_of(0, &c), third);
    assert_eq!(w.credit_of(0, &b), third + 29 * (pool / 2));
    assert_eq!(w.credit_of(0, &a), third + 29 * (pool / 2) + 30 * pool);
    assert_eq!(credits.len(), 3);
    assert_eq!(mined, credits.iter().map(|(_, v)| v).sum::<u128>());
    assert_eq!(treasury, mined, "the treasury is credited one for one");
    assert_eq!(voided, 0);
    // The hour's pool less the dust of dividing 250 MINE by three.
    assert_eq!(15_000 * MINE - mined, pool - 3 * third);
    assert_eq!(w.m.mined(), mined);
    assert_eq!(w.m.phase(0), None, "a credited hour is forgotten");
}

#[test]
fn a_device_that_was_away_catches_up_until_the_end_of_the_following_hour() {
    let mut w = World::new(params());
    let a = account(1);
    // It arrives in the last minute of hour 1 and does all of hour 0 and hour 1 so far.
    w.run_to(119);
    let w0 = w.mine(&a, 0, &ALL);
    let w1 = w.mine(&a, 1, &ALL);
    // One block later hour 0's claims have closed; hour 1's are open for another hour.
    w.run_to(120);
    let late = w.work(&account(2), 0, &[5]);
    assert_eq!(
        w.m.claim(&account(2), &claim_of(&late, 0)),
        Err(MiningError::ClaimsClosed)
    );
    w.mine(&account(2), 1, &[5]);
    w.land_beacon();
    w.prove(&a, &w0).unwrap();
    w.run_to(180);
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
    w.land_beacon();
    w.prove(&a, &w1).unwrap();
    w.run_to(240);
    assert_eq!(
        w.credit_of(1, &a),
        15_000 * MINE,
        "the other claim was never proven"
    );
    assert_eq!(w.credited(1).unwrap().3, 1);
}

#[test]
fn every_refusal_of_a_claim() {
    let p = Params {
        lane: LaneParams {
            general: 2,
            newcomers: 1,
        },
        ..params()
    };
    let mut w = World::new(p);
    let a = account(1);
    let claim = Claim {
        hour: 0,
        marks: 1,
        outputs_root: [0; 32],
        entropy: [0; 32],
    };
    assert_eq!(w.m.claim(&a, &claim), Err(MiningError::NotStarted));
    w.run_to(3);
    // An hour that has not begun; a mark that is no minute; no marks; a minute that has
    // not opened yet.
    assert_eq!(
        w.m.claim(&a, &Claim { hour: 1, ..claim }),
        Err(MiningError::HourNotBegun)
    );
    assert_eq!(
        w.m.claim(
            &a,
            &Claim {
                marks: 1 << 60,
                ..claim
            }
        ),
        Err(MiningError::BadMarks)
    );
    assert_eq!(
        w.m.claim(&a, &Claim { marks: 0, ..claim }),
        Err(MiningError::EmptyClaim)
    );
    assert_eq!(
        w.m.claim(
            &a,
            &Claim {
                marks: 1 << 4,
                ..claim
            }
        ),
        Err(MiningError::MinuteNotOpened)
    );
    assert!(!w.m.has_claimed(&a), "a refused claim leaves no trace");
    // The lane: one newcomer's place and two general ones.
    assert_eq!(w.m.claim(&a, &claim), Ok(Room::Newcomers));
    assert_eq!(w.m.claim(&account(2), &claim), Ok(Room::General));
    assert_eq!(w.m.claim(&account(3), &claim), Ok(Room::General));
    assert_eq!(
        w.m.claim(&account(4), &claim),
        Err(MiningError::Lane(LaneRefusal::Full))
    );
    assert_eq!(
        w.m.claim(&a, &claim),
        Err(MiningError::Lane(LaneRefusal::Full)),
        "a replacement takes room too"
    );
    // Two hours on, hour 0 is closed to claims.
    w.run_to(120);
    assert_eq!(
        w.m.claim(&account(5), &claim),
        Err(MiningError::ClaimsClosed)
    );
}

#[test]
fn a_minute_no_block_fell_in_cannot_be_mined() {
    let mut w = World::new(params());
    w.run_to(1);
    w.block(4 * MINUTE + 500); // nothing in minutes 2 and 3
    let a = account(1);
    assert!(w.m.piece_input(2, &a).is_none() && w.m.piece_input(3, &a).is_none());
    assert!(w.m.piece_input(4, &a).is_some());
    let claim = Claim {
        hour: 0,
        marks: 0b100,
        outputs_root: [0; 32],
        entropy: [0; 32],
    };
    assert_eq!(w.m.claim(&a, &claim), Err(MiningError::MinuteNotOpened));
    w.mine(&a, 0, &[0, 1, 4]);
}

#[test]
fn a_later_claim_replaces_an_earlier_one() {
    let mut w = World::new(params());
    let a = account(1);
    w.run_to(10);
    w.mine(&a, 0, &ALL[..11]);
    w.run_to(59);
    let full = w.mine(&a, 0, &ALL);
    assert_eq!(w.m.claim_of(0, &a).unwrap().count(), 60);
    w.run_to(120);
    w.land_beacon();
    w.prove(&a, &full).unwrap();
    w.run_to(180);
    // One share a minute, not one for each claim.
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
}

/// A world in which `a` mined all of hour 0, the beacon has landed, and nothing is
/// proven yet.
fn proving() -> (World, HourWork) {
    let mut w = World::new(params());
    w.run_to(59);
    let work = w.mine(&account(1), 0, &ALL);
    w.run_to(120);
    w.land_beacon();
    (w, work)
}

#[test]
fn every_refusal_of_a_check() {
    let a = account(1);
    // Before the beacon: not yet.
    let mut early = World::new(params());
    early.run_to(59);
    let work = early.mine(&a, 0, &ALL);
    let nothing = Check {
        hour: 0,
        openings: vec![],
    };
    assert_eq!(early.m.check(&a, &nothing), Err(MiningError::NotProving));
    early.run_to(120);
    assert_eq!(early.m.check(&a, &nothing), Err(MiningError::NotProving));
    assert_eq!(
        early.prove(&a, &work),
        Err(MiningError::WrongPieces),
        "no lot yet"
    );

    let (mut w, work) = proving();
    let good = w.answer(&a, &work).unwrap();
    // An hour nobody mined, and an account that made no claim.
    assert_eq!(
        w.m.check(
            &a,
            &Check {
                hour: 7,
                ..good.clone()
            }
        ),
        Err(MiningError::NotProving)
    );
    assert_eq!(w.m.check(&account(2), &good), Err(MiningError::NoClaim));
    // Not the picked pieces: too few, in another order, or another minute.
    let mut few = good.clone();
    few.openings.pop();
    assert_eq!(w.m.check(&a, &few), Err(MiningError::WrongPieces));
    let mut swapped = good.clone();
    swapped.openings.swap(0, 1);
    assert_eq!(w.m.check(&a, &swapped), Err(MiningError::WrongPieces));
    let lot = w.m.lot_of(0, &a).unwrap();
    let unpicked = (0..60u8).find(|m| !lot.contains(m)).unwrap();
    let mut other = good.clone();
    other.openings[0] = work
        .answer(&[unpicked], |m| {
            piece::work_with_proof(&w.m.piece_input(m as u64, &a).unwrap(), PIECE, 1 << 16)
        })
        .unwrap()
        .openings
        .remove(0);
    assert_eq!(w.m.check(&a, &other), Err(MiningError::WrongPieces));
    // A path that does not lead to the root.
    let mut path = good.clone();
    path.openings[1].path[0][0] ^= 1;
    assert_eq!(w.m.check(&a, &path), Err(MiningError::BadPath));
    // The right output with a proof of something else.
    let mut proof = good.clone();
    proof.openings[2].proof = good.openings[0].proof;
    assert_eq!(w.m.check(&a, &proof), Err(MiningError::BadProof));
    // None of that voided the claim: the right check is still accepted, once.
    assert_eq!(w.m.check(&a, &good), Ok(()));
    assert_eq!(w.m.check(&a, &good), Err(MiningError::AlreadyProven));
    // After crediting the hour is gone.
    w.run_to(180);
    assert_eq!(w.m.check(&a, &good), Err(MiningError::NotProving));
}

#[test]
fn anyone_may_send_an_accounts_check() {
    // The check carries no signature of the account's: everything in it is bound to the
    // account by the piece's input. So a relay can answer for a phone that has closed.
    let (mut w, work) = proving();
    let a = account(1);
    let bytes = w.answer(&a, &work).unwrap().encode();
    let relayed = Check::decode(&bytes).unwrap();
    assert_eq!(w.m.check(&a, &relayed), Ok(()));
    w.run_to(180);
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
}

/// Finds entropy for which the lot of a claim of all sixty minutes does or does not touch
/// minutes 40 to 59.
fn false_claim(hit: bool) -> (World, HourWork, bool) {
    let honest = account(1);
    for i in 0..200u64 {
        let mut w = World::new(params());
        let cheat = account(9);
        w.run_to(59);
        // Forty pieces done, twenty leaves filled with outputs that are not the pieces'.
        let mut work = w.work(&cheat, 0, &ALL[..40]);
        for m in 40..60u8 {
            work.record(
                m,
                piece::work(&tagged("test/not-the-input", &[&[m]]), PIECE),
            );
        }
        w.m.claim(&cheat, &claim_of(&work, i)).unwrap();
        let honest_work = w.mine(&honest, 0, &ALL);
        w.run_to(120);
        w.land_beacon();
        w.prove(&honest, &honest_work).unwrap();
        let touched = w.m.lot_of(0, &cheat).unwrap().iter().any(|&m| m >= 40);
        if touched == hit {
            return (w, work, touched);
        }
    }
    panic!("no such lot in 200 tries");
}

#[test]
fn a_false_claim_whose_lot_picks_a_piece_not_done_forfeits_the_hour() {
    let (mut w, work, touched) = false_claim(true);
    assert!(touched);
    let cheat = account(9);
    // It cannot answer. The proof of what it did put in the leaf is refused, because the
    // leaf's output is not this account's piece for that minute.
    let lot = w.m.lot_of(0, &cheat).unwrap();
    let check = work
        .answer(&lot, |m| {
            let input = if m < 40 {
                w.m.piece_input(m as u64, &cheat).unwrap()
            } else {
                tagged("test/not-the-input", &[&[m]])
            };
            piece::work_with_proof(&input, PIECE, 1 << 16)
        })
        .unwrap();
    assert_eq!(w.m.check(&cheat, &check), Err(MiningError::BadProof));
    w.run_to(180);
    // All forty pieces it did do are forfeit with the twenty it did not.
    assert_eq!(w.credit_of(0, &cheat), 0);
    let (credits, mined, _, voided) = w.credited(0).unwrap();
    assert_eq!((credits.len(), voided), (1, 1));
    assert_eq!(
        mined,
        15_000 * MINE,
        "the honest account shares with nobody"
    );
}

#[test]
fn a_false_claim_whose_lot_misses_is_paid_which_is_why_the_odds_matter() {
    // Three checks do not catch every false claim. This one's lot fell on three pieces
    // it had done, and it is paid for all sixty. `odds` computes how often that happens
    // and that it never pays on average: here 9,880 lots in 34,220.
    let (mut w, work, touched) = false_claim(false);
    assert!(!touched);
    let cheat = account(9);
    w.prove(&cheat, &work).unwrap();
    w.run_to(180);
    assert_eq!(w.credit_of(0, &cheat), 60 * (250 * MINE / 2));
    assert_eq!(
        draupnir_mining::odds::pass_chance(40, 60, 3),
        (9_880, 34_220)
    );
}

#[test]
fn a_claim_never_checked_earns_nothing_and_a_minute_nobody_mined_mints_nothing() {
    let mut w = World::new(params());
    w.run_to(59);
    let _unproven = w.mine(&account(1), 0, &ALL);
    let proven = w.mine(&account(2), 0, &[7]);
    w.run_to(120);
    w.land_beacon();
    w.prove(&account(2), &proven).unwrap();
    w.run_to(180);
    let (credits, mined, treasury, voided) = w.credited(0).unwrap();
    // Only minute 7 had a proven miner. The other fifty-nine minutes mint nothing, for
    // miners or for the treasury.
    assert_eq!(credits, vec![(account(2), 250 * MINE)]);
    assert_eq!((mined, treasury, voided), (250 * MINE, 250 * MINE, 1));
}

#[test]
fn an_hour_nobody_mined_still_has_a_beacon_and_credits_nothing() {
    let mut w = World::new(params());
    w.run_to(120);
    let genesis = *w.m.beacon();
    assert_ne!(w.land_beacon(), genesis);
    w.run_to(180);
    assert_eq!(w.credited(0).unwrap(), (vec![], 0, 0, 0));
    assert_eq!(w.m.mined(), 0);
}

#[test]
fn every_refusal_of_a_beacon() {
    let mut w = World::new(params());
    let p = beacon::compute(&[1; 32], BEACON, 1 << 16);
    assert_eq!(
        w.m.post_beacon(0, &p.y, &p.proof),
        Err(MiningError::NotStarted)
    );
    w.run_to(119);
    assert_eq!(
        w.m.post_beacon(0, &p.y, &p.proof),
        Err(MiningError::NoBeaconDue)
    );
    w.run_to(120);
    let (hour, seed) = w.m.beacon_due().unwrap();
    assert_eq!(hour, 0);
    let right = beacon::compute(&seed, BEACON, 1 << 16);
    assert_eq!(
        w.m.post_beacon(1, &right.y, &right.proof),
        Err(MiningError::WrongBeaconHour)
    );
    assert_eq!(
        w.m.post_beacon(0, &p.y, &p.proof),
        Err(MiningError::BadBeacon)
    );
    let short = beacon::compute(&seed, BEACON - 1, 1 << 16);
    assert_eq!(
        w.m.post_beacon(0, &short.y, &short.proof),
        Err(MiningError::BadBeacon)
    );
    assert!(w.m.post_beacon(0, &right.y, &right.proof).is_ok());
    // It lands once.
    assert_eq!(
        w.m.post_beacon(0, &right.y, &right.proof),
        Err(MiningError::NoBeaconDue)
    );
}

#[test]
fn with_no_beacon_nothing_is_credited_and_mining_goes_on() {
    let mut w = World::new(params());
    let a = account(1);
    w.run_to(59);
    let w0 = w.mine(&a, 0, &ALL);
    // Nobody posts a beacon for five hours. There is no fallback value.
    let genesis = *w.m.beacon();
    w.run_to(6 * 60);
    assert!(w.credited(0).is_none());
    assert_eq!(*w.m.beacon(), genesis);
    assert_eq!(w.m.phase(0), Some(Phase::AwaitingBeacon));
    // Mining went on, on the last beacon that landed.
    let w5 = w.mine(&a, 5, &ALL);
    assert_eq!(w.m.phase(4), Some(Phase::AwaitingBeacon));
    // The beacons then land in order, each built on the one before.
    let (due, seed0) = w.m.beacon_due().unwrap();
    assert_eq!(due, 0);
    let b0 = w.land_beacon();
    let (due, seed1) = w.m.beacon_due().unwrap();
    assert_eq!(due, 1);
    assert_ne!(seed0, seed1);
    w.prove(&a, &w0).unwrap();
    for _ in 1..=4 {
        w.land_beacon();
    }
    assert!(w.m.beacon_due().is_none(), "hour 5's claims are still open");
    assert_ne!(*w.m.beacon(), b0);
    // Everything that was waiting is credited at the next close.
    w.run_to(7 * 60);
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
    assert!((1..=4).all(|h| w.credited(h).is_some()));
    // Hour 5 was mined on the genesis beacon and is still good.
    w.run_to(7 * 60 + 1);
    w.land_beacon();
    w.prove(&a, &w5).unwrap();
    w.run_to(8 * 60);
    assert_eq!(w.credit_of(5, &a), 15_000 * MINE);
}

#[test]
fn a_beacon_that_lands_late_in_an_hour_leaves_time_to_answer() {
    let mut w = World::new(params());
    let a = account(1);
    w.run_to(59);
    let work = w.mine(&a, 0, &ALL);
    // It lands at minute 31 of hour 2: less than thirty minutes before the close.
    w.run_to(120 + 31);
    w.land_beacon();
    w.run_to(180);
    assert!(w.credited(0).is_none(), "not at this close");
    w.prove(&a, &work).unwrap();
    w.run_to(240);
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
    // At minute 30 exactly it is credited at the same hour's close.
    let mut w = World::new(params());
    w.run_to(120 + 30);
    w.land_beacon();
    w.run_to(180);
    assert!(w.credited(0).is_some());
}

#[test]
fn a_minutes_input_is_fixed_when_it_opens() {
    let mut w = World::new(params());
    let a = account(1);
    w.run_to(120);
    let before = w.m.piece_input(120, &a).unwrap();
    let old_beacon = *w.m.beacon();
    let new_beacon = w.land_beacon();
    // The minute that was open keeps its input; the next one is made from the new beacon
    // and its own block's seed.
    assert_eq!(w.m.piece_input(120, &a).unwrap(), before);
    w.run_to(121);
    let seed = tagged("test/chain-seed", &[&w.blocks.to_be_bytes()]);
    let chain = w.m.params().chain;
    assert_eq!(
        w.m.piece_input(121, &a).unwrap(),
        piece::input(&chain, &seed, &new_beacon, 121, &a)
    );
    assert_ne!(
        w.m.piece_input(121, &a).unwrap(),
        piece::input(&chain, &seed, &old_beacon, 121, &a)
    );
    // A second block in the same minute does not change it.
    w.block(121 * MINUTE + 30_000);
    assert_eq!(
        w.m.piece_input(121, &a).unwrap(),
        piece::input(&chain, &seed, &new_beacon, 121, &a)
    );
    // A minute that has not opened has no input: it cannot be worked on ahead.
    assert!(w.m.piece_input(122, &a).is_none());
}

#[test]
fn time_only_goes_forward() {
    let mut m = Mining::new(params());
    assert_eq!(
        m.begin_block(GENESIS - 1, &[0; 32]),
        Err(MiningError::BeforeGenesis)
    );
    assert!(m.begin_block(GENESIS + 5_000, &[0; 32]).is_ok());
    assert_eq!(
        m.begin_block(GENESIS + 4_999, &[0; 32]),
        Err(MiningError::TimeWentBack)
    );
    assert!(
        m.begin_block(GENESIS + 5_000, &[0; 32]).is_ok(),
        "two blocks may share a time"
    );
    assert_eq!(m.minute(), Some(0));
}

#[test]
fn a_halt_of_several_hours_closes_what_was_open_and_opens_nothing_in_between() {
    let mut w = World::new(params());
    let a = account(1);
    w.run_to(59);
    let w0 = w.mine(&a, 0, &ALL);
    // No block for five hours.
    let e = w.block(6 * HOUR);
    assert!(matches!(
        e[0],
        Effect::ClaimsClosed {
            hour: 0,
            claims: 1,
            ..
        }
    ));
    assert_eq!(w.m.phase(3), None, "an hour with no block never existed");
    assert!(w.m.piece_input(200, &a).is_none());
    w.land_beacon();
    w.prove(&a, &w0).unwrap();
    w.run_to(7 * 60);
    assert_eq!(w.credit_of(0, &a), 15_000 * MINE);
    // No beacon is owed for the hours that never were.
    assert!(w.m.beacon_due().is_none());
}

#[test]
fn the_lot_for_turns_comes_into_force_when_more_mine_than_the_lane_holds() {
    let p = Params {
        lane: LaneParams {
            general: 4,
            newcomers: 2,
        },
        ..params()
    };
    let mut w = World::new(p);
    w.run_to(0);
    // Six accounts claim in hour 0: four general places and two newcomers'.
    for i in 0..6 {
        w.mine(&account(i), 0, &[0]);
    }
    assert_eq!(
        w.m.claim(&account(6), &claim_of(&w.work(&account(6), 0, &[0]), 0)),
        Err(MiningError::Lane(LaneRefusal::Full))
    );
    // Hour 2 begins under the count of hour 0's claims: six miners, four places.
    w.run_to(120);
    let turns: Vec<bool> = (0..6)
        .map(|i| w.m.has_turn(2, &account(i)).unwrap())
        .collect();
    assert!(
        turns.iter().any(|t| !t),
        "with six for four places someone has no turn: {turns:?}"
    );
    for i in 0..6 {
        let work = w.work(&account(i), 2, &[0]);
        let got = w.m.claim(&account(i), &claim_of(&work, 2));
        if turns[i as usize] {
            assert_eq!(got, Ok(Room::General));
        } else {
            assert_eq!(got, Err(MiningError::Lane(LaneRefusal::NoTurn)));
        }
    }
    // A newcomer needs no turn and has its own room.
    assert_eq!(
        w.m.claim(&account(50), &claim_of(&w.work(&account(50), 2, &[0]), 2)),
        Ok(Room::Newcomers)
    );
}

#[test]
fn the_pool_halves_with_the_era() {
    let p = Params {
        halving_hours: 2,
        ..params()
    };
    let mut w = World::new(p);
    let a = account(1);
    w.run_to(179);
    let w0 = w.mine(&a, 1, &[0]);
    let w2 = w.mine(&a, 2, &[0]);
    w.run_to(180);
    w.land_beacon();
    w.land_beacon();
    w.prove(&a, &w0).unwrap();
    w.run_to(240);
    w.land_beacon();
    w.prove(&a, &w2).unwrap();
    w.run_to(300);
    assert_eq!(w.credit_of(1, &a), 250 * MINE);
    assert_eq!(w.credit_of(2, &a), 125 * MINE);
}

#[test]
fn the_lot_is_drawn_from_the_beacon_and_not_from_anything_known_at_the_claim() {
    // Two chains identical up to the block that closes the claims, which carries another
    // seed in the second. The claims are the same; the beacons differ; so do the lots.
    let run = |extra_block: bool| {
        let mut w = World::new(params());
        w.run_to(59);
        w.mine(&account(1), 0, &ALL);
        w.run_to(119);
        if extra_block {
            w.block(119 * MINUTE + 1);
        }
        w.run_to(120);
        w.land_beacon();
        (
            w.m.claim_of(0, &account(1)).copied().unwrap(),
            *w.m.beacon(),
            w.m.lot_of(0, &account(1)).unwrap(),
        )
    };
    let (claim_a, beacon_a, lot_a) = run(false);
    let (claim_b, beacon_b, lot_b) = run(true);
    assert_eq!(claim_a, claim_b);
    assert_ne!(beacon_a, beacon_b);
    assert_ne!(lot_a, lot_b);
}

/// The whole path once at the size a real minute's piece has, with a short beacon.
#[test]
fn three_minutes_at_the_recommended_piece_size() {
    let recommended = Params::recommended([0xD7; 32], GENESIS);
    assert_eq!(recommended.piece_squarings, 180_000);
    let p = Params {
        beacon_squarings: BEACON,
        ..recommended
    };
    let mut w = World::new(p);
    let a = account(1);
    w.run_to(2);
    let work = w.mine(&a, 0, &[0, 1, 2]);
    w.run_to(120);
    w.land_beacon();
    let check = w
        .answer_with(&a, &work, 180_000)
        .expect("three pieces were done and all three are picked");
    assert_eq!(check.encode().len(), 2_127);
    w.m.check(&a, &check).unwrap();
    w.run_to(180);
    assert_eq!(w.credit_of(0, &a), 750 * MINE);
}
