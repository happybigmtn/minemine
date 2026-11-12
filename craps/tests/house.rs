//! The house seats' strategy is the chain's own (`lane/fair`): `cover` with its worths drawn.
//! These tests pin it; the TypeScript does not.
use mine_core::{Action, GameModule, HeatConfig, Json, PhaseKind, Rng};
use mine_craps::house::{cover, house};
use mine_craps::{Craps, CrapsState};

fn at_bet(seed: i32) -> CrapsState {
    let config = HeatConfig {
        game: "craps".into(),
        seats: 8,
        buy_in: "1000".into(),
        payout_bps: vec![6_500, 3_500],
        scheme: None,
        heats: None,
        tally: None,
        room: None,
        options: Json::Obj(Default::default()),
    };
    let mut rng = Rng::seeded(seed);
    let mut s = Craps.init(&config, &mut rng).unwrap();
    while Craps.phase(&s).kind != PhaseKind::Act {
        s = Craps.advance(&s, &mut rng).0;
    }
    s
}

#[test]
fn the_house_places_every_chip_and_its_answer_to_a_chip_is_a_draw() {
    let s = at_bet(5);
    // A seat has put its chip on the 7. cover answers on the 6 or the 8, a tie it draws; the
    // house's drawn worths also put it on the 5 or the 9 now and then.
    let seven = s.spots.iter().position(|sp| sp.totals == [7]).unwrap();
    let s = Craps
        .apply(&s, 0, &Action::new(&s.spots[seven].id), 0)
        .unwrap();
    let mut by_cover = std::collections::BTreeSet::new();
    let mut by_house = std::collections::BTreeSet::new();
    for seed in 0..2_000 {
        let c = cover(&s, 1, &mut Rng::seeded(seed));
        let h = house(&s, 1, &mut Rng::seeded(seed));
        assert_eq!(h.len() as i64, s.left[1]);
        by_cover.insert(c[0].kind.clone());
        by_house.insert(h[0].kind.clone());
    }
    assert_eq!(by_cover.len(), 2, "{by_cover:?}");
    assert!(
        by_house.len() > 2 && by_house.is_superset(&by_cover),
        "{by_house:?}"
    );
}

#[test]
fn seven_house_seats_spread_over_the_spots() {
    let mut state = at_bet(9);
    let mut spots = std::collections::BTreeSet::new();
    for seat in 1..8 {
        for a in house(&state, seat, &mut Rng::seeded(seat as i32)) {
            state = Craps.apply(&state, seat, &a, 0).unwrap();
            spots.insert(a.kind);
        }
    }
    assert!(spots.len() >= 5, "{spots:?}");
}
