//! Holds a minute's input, an hour's tree, the claim, the lot and the lot for turns to
//! `chain/entropy/vectors/protocol.txt`, which `tools/protocol.py` wrote without any of
//! this crate's code.

use std::collections::BTreeMap;

use draupnir_mining::claim::{lot, Claim};
use draupnir_mining::entropy::hash::{hex, Hash};
use draupnir_mining::entropy::merkle;
use draupnir_mining::lane::{has_turn, LaneParams, TurnBase};
use draupnir_mining::miner::HourWork;
use draupnir_mining::piece;

fn vectors() -> BTreeMap<&'static str, &'static str> {
    include_str!("../../entropy/vectors/protocol.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split_once(' ').expect("a name and a value"))
        .collect()
}

fn join(hashes: &[Hash]) -> String {
    hashes.iter().map(|h| hex(h)).collect()
}

fn list(minutes: &[u8]) -> String {
    minutes
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn a_piece_a_claim_and_its_lot_match_python() {
    let v = vectors();
    let account = [5u8; 32];
    let input = piece::input(&[0xD7; 32], &[2; 32], &[3; 32], 4, &account);
    assert_eq!(hex(&input), v["mine.input"]);
    let proved = piece::work_with_proof(&input, 200, 1 << 16);
    assert_eq!(hex(proved.y.as_bytes()), v["mine.output200"]);

    let mut work = HourWork::new(9);
    work.record(7, proved.y);
    let claim = work.claim([6; 32]).unwrap();
    assert_eq!(hex(&claim.outputs_root), v["mine.outputs_root"]);
    assert_eq!(hex(&claim.encode()), v["mine.claim"]);
    assert_eq!(hex(&claim.digest(&account)), v["mine.claim_digest"]);
    let opening = work.opening(7, &proved).unwrap();
    assert_eq!(join(&opening.path), v["mine.path7"]);
    // A path from near the end of sixty leaves, which is one digest shorter.
    let mut outputs = [None; 60];
    outputs[7] = Some(proved.y);
    let path58 = merkle::path(&piece::leaves(&outputs), 58).unwrap();
    assert_eq!(path58.len(), 5);
    assert_eq!(join(&path58), v["mine.path58"]);

    let full = Claim {
        marks: (1 << 60) - 1,
        ..claim
    };
    assert_eq!(list(&lot(&[8; 32], &account, &full, 3)), v["mine.lot.dec"]);
    let sparse = Claim {
        marks: 0b1010_0000_0000_0000_0000_1001,
        ..claim
    };
    assert_eq!(
        list(&lot(&[8; 32], &account, &sparse, 3)),
        v["mine.lot_sparse.dec"]
    );
}

#[test]
fn a_turn_matches_python() {
    let v = vectors();
    let p = LaneParams {
        general: 1_000,
        newcomers: 50,
    };
    let base = TurnBase {
        beacon: [7; 32],
        miners: 10_000,
    };
    assert_eq!(
        (has_turn(&p, &base, 5, &[5; 32]) as u8).to_string(),
        v["mine.turn.dec"]
    );
}
