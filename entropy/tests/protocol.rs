//! Holds the tree, the draws, the beacon and the seats' construction to
//! `vectors/protocol.txt`, which `tools/protocol.py` wrote without any of this crate's code.

use std::collections::BTreeMap;

use draupnir_entropy::beacon::{self, BeaconInput, Draw};
use draupnir_entropy::hash::{hex, tagged, Hash};
use draupnir_entropy::merkle;
use draupnir_entropy::seat::{card, sealed, ChainKind, Round, SeatChain, SeatId, Standing};
use draupnir_entropy::vdf::{evaluate, hash_to_group};

fn vectors() -> BTreeMap<&'static str, &'static str> {
    include_str!("../vectors/protocol.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split_once(' ').expect("a name and a value"))
        .collect()
}

fn join(hashes: &[Hash]) -> String {
    hashes.iter().map(|h| hex(h)).collect()
}

fn list(numbers: impl IntoIterator<Item = u64>) -> String {
    numbers
        .into_iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn the_framing_and_the_tree_match_python() {
    let v = vectors();
    assert_eq!(hex(&tagged("a", &[b"bc", b""])), v["tagged"]);
    let leaves: Vec<Hash> = (0..5u64).map(|i| merkle::leaf(&i.to_be_bytes())).collect();
    assert_eq!(hex(&merkle::root(&leaves)), v["merkle.root5"]);
    assert_eq!(hex(&merkle::root(&[])), v["merkle.root0"]);
    assert_eq!(
        join(&merkle::path(&leaves, 4).unwrap()),
        v["merkle.path5.4"]
    );
    assert_eq!(
        join(&merkle::path(&leaves, 1).unwrap()),
        v["merkle.path5.1"]
    );
}

#[test]
fn the_draws_match_python() {
    let v = vectors();
    let b7 = [7u8; 32];
    let mut d = Draw::new(&b7, beacon::CLAIM_LOT, b"ctx");
    assert_eq!(list((0..3).map(|_| d.below(60))), v["draw.below60x3.dec"]);
    assert_eq!(
        list(Draw::new(&b7, beacon::CLAIM_LOT, b"ctx").distinct(60, 3)),
        v["draw.distinct60of3.dec"]
    );
    // A chance in amounts of money is a draw below the denominator: the draw is below the
    // numerator exactly when Python's is.
    let big: u128 = v["draw.big.dec"].parse().unwrap();
    let den = (1u128 << 127) + 1;
    assert!(Draw::new(&b7, beacon::BANK_DIRECTION, b"").chance_u128(big + 1, den));
    assert!(!Draw::new(&b7, beacon::BANK_DIRECTION, b"").chance_u128(big, den));
}

#[test]
fn the_beacon_matches_python() {
    let v = vectors();
    let chain = [0xD7u8; 32];
    let genesis = beacon::genesis(&chain);
    assert_eq!(hex(&genesis), v["beacon.genesis"]);
    let seed = BeaconInput {
        chain,
        hour: 5,
        previous: genesis,
        claims_root: [2; 32],
        closing_seed: [3; 32],
    }
    .seed();
    assert_eq!(hex(&seed), v["beacon.seed"]);
    let p = beacon::compute(&seed, 200, 1 << 16);
    assert_eq!(hex(p.y.as_bytes()), v["beacon.output200"]);
    assert_eq!(evaluate(&hash_to_group(&seed), 200), p.y);
    let value = beacon::check(&seed, 200, &p.y, &p.proof).unwrap();
    assert_eq!(hex(&value), v["beacon.value"]);
    let step = beacon::bank_step(&value, 250, 1000);
    assert_eq!(
        format!("{},{}", step.flips_mood as u8, step.buys_mine as u8),
        v["beacon.bank.dec"]
    );
    assert_eq!(
        beacon::ember_hour(&value, 3).to_string(),
        v["beacon.ember_hour.dec"]
    );
    assert_eq!(
        hex(&beacon::validator_ticket(&value, b"op-1")),
        v["beacon.validator_ticket"]
    );
    assert_eq!(
        list(beacon::rotation(&value, 2, 5)),
        v["beacon.rotation.dec"]
    );
}

#[test]
fn a_seats_chains_and_a_rounds_value_match_python() {
    let v = vectors();
    let chain = [0xC4u8; 32];
    let id = |seat| SeatId {
        chain,
        table: 77,
        seat,
    };
    let seat0 = SeatChain::new(&id(0), ChainKind::Round, &[1; 32], 6);
    let seat1 = SeatChain::new(&id(1), ChainKind::Round, &[2; 32], 6);
    let seat2 = SeatChain::new(&id(2), ChainKind::Round, &[3; 32], 6);
    let cards0 = SeatChain::new(&id(0), ChainKind::Card, &[1; 32], 6);
    assert_eq!(hex(&seat0.commitment()), v["seat.commitment"]);
    assert_eq!(hex(&seat0.link(1).unwrap()), v["seat.link1"]);
    assert_eq!(hex(&seat0.link(6).unwrap()), v["seat.link6"]);
    assert_eq!(hex(&cards0.commitment()), v["seat.card_commitment"]);
    let link = seat0.link(1).unwrap();
    let hash = sealed(&id(0), 1, 0, b"red", &link);
    assert_eq!(hex(&hash), v["seat.sealed"]);

    // Three seats. Seat 0 seals one choice, one action is taken in the open, seat 1 does
    // not open.
    let mut standings = vec![
        Standing::new(id(0), seat0.commitment()),
        Standing::new(id(1), seat1.commitment()),
        Standing::new(id(2), seat2.commitment()),
    ];
    let mut round = Round::new(chain, 77, 1, 3, 750);
    round.seal(0, hash).unwrap();
    round.act([2; 32]).unwrap();
    round.close(10, 10_000, [0xB1; 32]).unwrap();
    round
        .open(&mut standings[0], 11, 10_200, &link, &[b"red"])
        .unwrap();
    round
        .open(&mut standings[2], 12, 10_400, &seat2.link(1).unwrap(), &[])
        .unwrap();
    let mix = round.finish(&mut standings, 10_751, &[9; 32]).unwrap();
    assert_eq!(mix.missed, vec![1]);
    assert_eq!(hex(&mix.value), v["round.value"]);
    assert_eq!(hex(&mix.seed()), v["round.seed"]);
    assert_eq!(hex(&mix.delay_input()), v["round.delay_input"]);
    assert_eq!(
        hex(&card(&mix.seed(), &cards0.link(1).unwrap())),
        v["seat.card"]
    );
}
