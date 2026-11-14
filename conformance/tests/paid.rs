//! The table layer pays each game by the game's own paid places and split, as its TypeScript
//! module declares them (`paid`, through `payoutFor`), at every seat count the game allows.
//! `vectors/paid.json` is written by the TypeScript, and `vectors/skill-paid.json` for the three
//! skill tables (`gen/skill.ts`); the catalogue's split and a heat the table layer makes must
//! equal them.
use mine_conformance::{field, int, list, read_json};
use mine_core::{paid_places, Json};
use mine_table::games::{self, Timing};

const TIMING: Timing = Timing {
    act_ms: 9_000,
    show_ms: 3_000,
    pay_ms: 1_250,
};

/// Every game's split by seat count, as the TypeScript wrote it: the five older games and the
/// three skill tables.
fn vectors() -> Json {
    let (Json::Obj(mut all), Json::Obj(skill), Json::Obj(sprint), Json::Obj(well)) = (
        read_json("paid.json"),
        read_json("skill-paid.json"),
        read_json("sprint-paid.json"),
        read_json("well-paid.json"),
    ) else {
        panic!("the paid vectors are not objects")
    };
    all.extend(skill);
    all.extend(sprint);
    all.extend(well);
    Json::Obj(all)
}

/// Check one game's split at every seat count against the TypeScript's, and return the number of
/// places it pays at each seat count from its fewest to its most.
fn check(name: &str) -> Vec<usize> {
    let vectors = vectors();
    let by_seats = field(&vectors, name)
        .as_obj()
        .unwrap_or_else(|| panic!("{name}: not an object"));
    let game = games::catalogue()
        .iter()
        .find(|g| g.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the catalogue"));
    let (min, max) = game.seats;
    let mut want_seats: Vec<usize> = by_seats.keys().map(|k| k.parse().unwrap()).collect();
    want_seats.sort_unstable();
    assert_eq!(
        want_seats,
        (min..=max).collect::<Vec<_>>(),
        "{name}: the catalogue seats another range than the TypeScript"
    );
    let mut places = Vec::new();
    for seats in min..=max {
        let want: Vec<u32> = list(&by_seats[&seats.to_string()])
            .iter()
            .map(|b| int(b) as u32)
            .collect();
        let split = (game.payout)(seats).expect("a split");
        assert_eq!(split, want, "{name} at {seats} seats");
        let heat = game.heat(1, seats, 1_000, TIMING, [7; 32]).expect("a heat");
        assert_eq!(heat.payout_bps(), want, "{name}'s heat at {seats} seats");
        places.push(paid_places(&want));
    }
    assert!((game.payout)(max + 1).is_err() && (game.payout)(min - 1).is_err());
    places
}

#[test]
fn roulette_pays_the_frameworks_default_three_at_eight() {
    assert_eq!(check("roulette"), [1, 1, 2, 2, 3, 3, 3]);
}

#[test]
fn high_or_low_pays_the_frameworks_default_as_its_module_declares_none() {
    assert_eq!(check("highlow"), [1, 1, 2, 2, 3, 3, 3]);
}

#[test]
fn craps_pays_two_at_every_seat_count() {
    assert_eq!(check("craps"), [2; 7]);
}

#[test]
fn dragon_tiger_pays_by_seat_count() {
    assert_eq!(check("dragon-tiger"), [1, 1, 2, 2, 3, 3, 3]);
}

#[test]
fn dream_catcher_pays_two_at_every_seat_count() {
    assert_eq!(check("dream-catcher"), [2; 7]);
}

#[test]
fn roulette_with_lanterns_pays_the_frameworks_default_three_at_eight() {
    assert_eq!(check("skill-roulette"), [1, 1, 2, 2, 3, 3, 3]);
}

#[test]
fn dragon_tiger_on_two_sides_pays_by_seat_count() {
    assert_eq!(check("skill-dragon-tiger"), [1, 1, 2, 2, 3, 3, 3]);
}

#[test]
fn craps_a_shooters_outcome_pays_two_from_four_seats() {
    assert_eq!(check("skill-craps"), [1, 1, 2, 2, 2, 2, 2]);
}

#[test]
fn blackjack_pays_two_from_four_seats_at_the_six_the_chain_seats() {
    // The module takes up to eight seats; the chain's table is the owner's six.
    let vectors = vectors();
    let by_seats = field(&vectors, "skill-blackjack");
    let game = games::catalogue()
        .iter()
        .find(|g| g.name == "skill-blackjack")
        .expect("Blackjack is in the catalogue");
    assert_eq!(game.seats, (2, 6));
    for seats in 2..=6 {
        let want: Vec<u32> = list(field(by_seats, &seats.to_string()))
            .iter()
            .map(|b| int(b) as u32)
            .collect();
        assert_eq!(
            (game.payout)(seats).expect("a split"),
            want,
            "{seats} seats"
        );
        assert_eq!(paid_places(&want), if seats >= 4 { 2 } else { 1 });
    }
}

#[test]
fn sprint_pays_two_at_every_seat_count() {
    assert_eq!(check("skill-sprint"), [2; 5]);
}

#[test]
fn the_well_pays_two_from_four_seats_up_to_its_six() {
    assert_eq!(check("skill-the-well"), [1, 1, 2, 2, 2]);
}

#[test]
fn hold_the_line_pays_two_from_four_seats() {
    assert_eq!(check("skill-hold-the-line"), [1, 1, 2, 2, 2]);
}

#[test]
fn every_game_in_the_catalogue_is_in_the_vectors() {
    let vectors = vectors();
    let named: Vec<&str> = games::catalogue()
        .iter()
        .map(|g| g.name)
        .filter(|n| *n != "breaks")
        .collect();
    let Json::Obj(fields) = &vectors else {
        panic!("paid.json is not an object")
    };
    let mut have: Vec<&str> = fields.keys().map(String::as_str).collect();
    let mut want = named.clone();
    have.sort_unstable();
    want.sort_unstable();
    assert_eq!(have, want);
}
